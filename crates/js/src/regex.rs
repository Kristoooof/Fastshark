//! Regular expressions: a backtracking matcher with a limit on its work, so
//! that no pattern can freeze a page.

use crate::unicode::{fold, folding};
use crate::value::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    /// The text consists of characters, not of UTF-16 units.
    pub unicode: bool,
    /// The flag `v`, with more kinds of sets.
    pub sets: bool,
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
                'u' => &mut o.unicode,
                'v' => &mut o.sets,
                'y' => &mut o.sticky,
                'g' => &mut o.global,
                'd' => &mut o.indices,
                _ => return None,
            };
            if std::mem::replace(f, true) {
                return None;
            }
        }
        if o.sets && std::mem::replace(&mut o.unicode, true) {
            return None;
        }
        Some(o)
    }
}

/// A set of characters as sorted, separate ranges.
#[derive(Clone, Debug, Default, PartialEq)]
struct Class {
    ranges: Vec<(u32, u32)>,
    negated: bool,
    /// The set has folded characters, by the rules of the `u` flag or without.
    folded: Option<bool>,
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
        let known = |c: &u32| self.search(self.folded.map_or(*c, |u| fold(*c, u)));
        self.ascii = (0..128).filter(known).fold(0, |m, c| m | 1 << c);
    }

    fn search(&self, c: u32) -> bool {
        let i = self.ranges.partition_point(|r| r.1 < c);
        self.ranges.get(i).is_some_and(|r| r.0 <= c)
    }

    fn has(&self, c: u32) -> bool {
        if c < 128 { self.ascii >> c & 1 == 1 } else { self.search(self.folded.map_or(c, |u| fold(c, u))) }
    }

    /// From now on, case does not matter.
    fn ignore_case(&mut self, unicode: bool) {
        self.finish();
        let more: Vec<u32> = folding(unicode).iter().filter(|(c, _)| self.search(*c)).map(|p| p.1).collect();
        more.into_iter().for_each(|c| self.add(c, c));
        self.folded = Some(unicode);
        self.finish();
    }

    /// Replaces everything by its folded form.
    fn fold_all(&mut self) {
        self.finish();
        let changes: Vec<(u32, u32)> = folding(true).iter().filter(|(c, _)| self.search(*c)).copied().collect();
        if changes.is_empty() {
            return;
        }
        let mut gone = Class::default();
        changes.iter().for_each(|(c, _)| gone.add(*c, *c));
        gone.finish();
        *self = self.without(&gone);
        changes.iter().for_each(|(_, f)| self.add(*f, *f));
        self.finish();
    }

    fn of(ranges: Vec<(u32, u32)>) -> Class {
        let mut c = Class { ranges, ..Default::default() };
        c.finish();
        c
    }

    fn both(&self, other: &Class) -> Class {
        let (mut i, mut k, mut out) = (0, 0, Vec::new());
        while let (Some(a), Some(b)) = (self.ranges.get(i), other.ranges.get(k)) {
            let (from, to) = (a.0.max(b.0), a.1.min(b.1));
            if from <= to {
                out.push((from, to));
            }
            if a.1 < b.1 { i += 1 } else { k += 1 }
        }
        Class::of(out)
    }

    fn without(&self, other: &Class) -> Class {
        self.both(&other.invert())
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
        out.finish();
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Char(u32),
    /// A folded character, and whether by the rules of the `u` flag.
    CharOfAnyCase(u32, bool),
    /// Anything, or anything but line ends.
    Any(bool),
    Class(u32),
    /// Tries the first place, and later the second.
    Split(u32, u32),
    Jump(u32),
    Save(u32),
    /// Of the text, or of any line.
    Start(bool),
    End(bool),
    /// The second is set if case does not matter for `u`.
    Boundary(bool, bool),
    /// The same text as a group, and whether case matters not.
    Back(u32, bool),
    /// Goes on at the place given unless the group has something.
    Unless(u32, u32),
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

/// Flags that a part of a pattern can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Flags {
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
}

#[derive(Debug)]
enum Node {
    Char(u32, bool),
    Any(bool),
    Class(Class),
    Sequence(Vec<Node>),
    Either(Vec<Node>),
    Group(Box<Node>, Option<u32>),
    Start(bool),
    End(bool),
    Boundary(bool, bool),
    Back(u32, bool),
    NamedBack(String, bool),
    Look { ahead: bool, negated: bool, body: Box<Node> },
    Repeat { body: Box<Node>, min: u32, max: u32, greedy: bool, groups: (u32, u32) },
}

/// Whether a part of a pattern can match without any character.
fn may_be_empty(n: &Node) -> bool {
    match n {
        Node::Char(..) | Node::Any(_) | Node::Class(_) => false,
        Node::Sequence(all) => all.iter().all(may_be_empty),
        Node::Either(all) => all.iter().any(may_be_empty),
        Node::Group(body, _) => may_be_empty(body),
        Node::Repeat { body, min, .. } => *min == 0 || may_be_empty(body),
        _ => true,
    }
}

/// Characters, and texts of several ones.
#[derive(Clone, Debug, Default)]
struct Set {
    chars: Class,
    texts: Vec<Vec<u32>>,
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
    /// For every name the alternatives around it: number and branch.
    places: Vec<Vec<(u32, u32)>>,
    place: Vec<(u32, u32)>,
    alternatives: u32,
    has_names: bool,
    depth: u32,
    total_groups: u32,
    flags: Flags,
    /// Names that `\\k` uses.
    references: Vec<String>,
}

type Result<X> = std::result::Result<X, String>;

fn is_word(c: u32) -> bool {
    matches!(c, 48..=57 | 65..=90 | 95 | 97..=122)
}

fn is_line_end(c: u32) -> bool {
    matches!(c, 10 | 13 | 0x2028 | 0x2029)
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

/// Finding all characters with some property takes a while, and pages use the
/// same few again and again.
fn property_class(name: &str) -> Option<Class> {
    type Known = std::collections::HashMap<String, Option<Class>>;
    static KNOWN: std::sync::Mutex<Option<Known>> = std::sync::Mutex::new(None);
    let find = || crate::unicode::property(name).map(Class::of);
    let Ok(mut known) = KNOWN.lock() else { return find() };
    let known = known.get_or_insert_default();
    if known.len() > 100 {
        known.clear();
    }
    known.entry(name.into()).or_insert_with(find).clone()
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
        self.alternatives += 1;
        self.place.push((self.alternatives, 0));
        let mut all = vec![self.sequence()?];
        while self.eat('|') {
            if let Some(p) = self.place.last_mut() {
                p.1 += 1;
            }
            all.push(self.sequence()?);
        }
        self.place.pop();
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
        let is_look = matches!(body, Node::Look { ahead, .. } if !ahead || self.options.unicode);
        if is_look || matches!(body, Node::Start(_) | Node::End(_) | Node::Boundary(..)) {
            return Err("nothing to repeat".into());
        }
        let greedy = !self.eat('?');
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
            '^' => Node::Start(self.flags.multiline),
            '$' => Node::End(self.flags.multiline),
            '.' => Node::Any(self.flags.dot_all),
            '(' => return self.group(),
            '[' if self.options.sets => {
                let s = self.nested_set()?;
                self.set_node(s)
            }
            '[' => {
                let c = self.class()?;
                self.class_node(c)
            }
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
                self.char_node(c)
            }
            ']' | '}' if self.options.unicode => return Err("lone bracket".into()),
            _ => self.char_node(c),
        })
    }

    fn char_node(&self, c: u32) -> Node {
        let i = self.flags.ignore_case;
        Node::Char(if i { fold(c, self.options.unicode) } else { c }, i)
    }

    fn class_node(&self, mut c: Class) -> Node {
        c.finish();
        if self.flags.ignore_case {
            c.ignore_case(self.options.unicode);
        }
        Node::Class(c)
    }

    /// The longest texts are tried first.
    fn set_node(&self, mut s: Set) -> Node {
        let chars = self.class_node(s.chars);
        if s.texts.is_empty() {
            return chars;
        }
        s.texts.sort_by_key(|t| std::cmp::Reverse(t.len()));
        s.texts.dedup();
        let text = |t: &Vec<u32>| Node::Sequence(t.iter().map(|c| self.char_node(*c)).collect());
        let (long, empty): (Vec<_>, Vec<_>) = s.texts.iter().partition(|t| !t.is_empty());
        let all = long.into_iter().map(text).chain([chars]);
        Node::Either(all.chain(empty.into_iter().map(text)).collect())
    }

    fn group(&mut self) -> Result<Node> {
        let mut index = None;
        let mut look = None;
        let outer = self.flags;
        if self.starts("?:") {
            self.pos += 2;
        } else if self.starts("?")
            && !matches!(self.src.get(self.pos + 1).copied().and_then(char::from_u32), Some('=' | '!' | '<'))
        {
            self.pos += 1;
            self.modifiers()?;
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
                // Two groups may share a name if only one can take part.
                let apart = |p: &Vec<(u32, u32)>| p.iter().any(|a| self.place.iter().any(|b| a.0 == b.0 && a.1 != b.1));
                if self.names.iter().zip(&self.places).any(|(n, p)| n.0 == name && !apart(p)) {
                    return Err("duplicate capture group name".into());
                }
                self.names.push((name, self.groups));
                self.places.push(self.place.clone());
            }
        }
        let body = Box::new(self.either()?);
        if !self.eat(')') {
            return Err("unterminated group".into());
        }
        self.flags = outer;
        Ok(match look {
            Some((ahead, negated)) => Node::Look { ahead, negated, body },
            None => Node::Group(body, index),
        })
    }

    /// `i-ms:` after `(?`.
    fn modifiers(&mut self) -> Result<()> {
        let (mut on, mut seen, mut any) = (true, String::new(), false);
        loop {
            let c = self.peek();
            self.pos += 1;
            let flag = match c {
                Some('i') => &mut self.flags.ignore_case,
                Some('m') => &mut self.flags.multiline,
                Some('s') => &mut self.flags.dot_all,
                Some('-') if on => {
                    on = false;
                    continue;
                }
                Some(':') if any => return Ok(()),
                _ => return Err("invalid group".into()),
            };
            *flag = on;
            any = true;
            if let Some(c) = c {
                if seen.contains(c) {
                    return Err("repeated flag in a group".into());
                }
                seen.push(c);
            }
        }
    }

    /// The name of a group, up to and with `>`.
    fn name(&mut self) -> Result<String> {
        let wrong = || Err("invalid capture group name".to_string());
        let mut out = String::new();
        loop {
            let Some(mut c) = self.src.get(self.pos).copied() else { return wrong() };
            self.pos += 1;
            if c == '>' as u32 && !out.is_empty() {
                return Ok(out);
            }
            if c == '\\' as u32 {
                if !self.eat('u') {
                    return wrong();
                }
                let Some(v) = self.code_point(true) else { return wrong() };
                c = v;
            } else if (0xD800..0xDC00).contains(&c)
                && let Some(low) = self.src.get(self.pos).filter(|l| (0xDC00..0xE000).contains(*l))
            {
                c = 0x1_0000 + ((c - 0xD800) << 10) + low - 0xDC00;
                self.pos += 1;
            }
            let fits = |c: &char| {
                if out.is_empty() { crate::unicode::is_name_start(*c) } else { crate::unicode::is_name_part(*c) }
            };
            match char::from_u32(c).filter(fits) {
                Some(c) => out.push(c),
                None => return wrong(),
            }
        }
    }

    /// What follows `\\u`: `{…}` or four digits, perhaps two halves of a pair.
    fn code_point(&mut self, unicode: bool) -> Option<u32> {
        if unicode && self.eat('{') {
            let (mut v, mut any) = (0u32, false);
            while let Some(d) = self.peek().and_then(|c| c.to_digit(16)) {
                v = v.saturating_mul(16).saturating_add(d);
                any = true;
                self.pos += 1;
            }
            return (any && v <= 0x10_FFFF && self.eat('}')).then_some(v);
        }
        let a = self.hex(4)?;
        if unicode && (0xD800..0xDC00).contains(&a) && self.starts("\\u") {
            let start = self.pos;
            self.pos += 2;
            match self.hex(4) {
                Some(b) if (0xDC00..0xE000).contains(&b) => return Some(0x1_0000 + ((a - 0xD800) << 10) + b - 0xDC00),
                _ => self.pos = start,
            }
        }
        Some(a)
    }

    fn escape(&mut self) -> Result<Node> {
        let Some(c) = self.peek() else { return Err("\\ at end of pattern".into()) };
        match c {
            'b' | 'B' => {
                self.pos += 1;
                let more = self.flags.ignore_case && self.options.unicode;
                return Ok(Node::Boundary(c == 'b', more));
            }
            '1'..='9' => {
                let start = self.pos;
                let n = self.number().unwrap_or(0);
                if n <= self.total_groups {
                    return Ok(Node::Back(n, self.flags.ignore_case));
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
                let name = self.name()?;
                self.references.push(name.clone());
                return Ok(Node::NamedBack(name, self.flags.ignore_case));
            }
            _ => {}
        }
        if self.options.sets && c == 'p' {
            let start = self.pos;
            if let Some(s) = self.sequences()? {
                return Ok(self.set_node(s));
            }
            self.pos = start;
        }
        match self.class_escape(false)? {
            Ok(class) => Ok(self.class_node(class)),
            Err(c) => Ok(self.char_node(c)),
        }
    }

    /// `\\p{…}` with a property that only several characters have together.
    fn sequences(&mut self) -> Result<Option<Set>> {
        self.pos += 1;
        let name = self.property_name()?;
        let Some((ranges, texts)) = crate::unicode::sequences(&name) else { return Ok(None) };
        let texts = texts.iter().map(|t| t.chars().map(u32::from).collect()).collect();
        Ok(Some(Set { chars: Class::of(ranges), texts }))
    }

    fn property_name(&mut self) -> Result<String> {
        let end = self.src[self.pos..].iter().position(|c| *c == '}' as u32);
        let Some(end) = end.filter(|_| self.peek() == Some('{')) else {
            return Err("invalid property name".into());
        };
        let name = self.src[self.pos + 1..self.pos + end].iter().filter_map(|c| char::from_u32(*c)).collect();
        self.pos += end + 1;
        Ok(name)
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
    /// `inside`: of `[…]`.
    fn class_escape(&mut self, inside: bool) -> Result<std::result::Result<Class, u32>> {
        let Some(c) = self.peek() else { return Err("\\ at end of pattern".into()) };
        let raw = self.src[self.pos];
        self.pos += 1;
        let unicode = self.options.unicode;
        if let Some(mut class) = escape_class(c.to_ascii_lowercase()).filter(|_| c.is_ascii_alphabetic()) {
            if c.eq_ignore_ascii_case(&'w') && unicode && self.flags.ignore_case {
                // These two are written like s and k.
                class.add(0x17F, 0x17F);
                class.add(0x212A, 0x212A);
            }
            class.finish();
            return Ok(Ok(if c.is_ascii_uppercase() { class.invert() } else { class }));
        }
        Ok(Err(match c {
            'p' | 'P' if unicode => {
                let name = self.property_name()?;
                let Some(mut class) = property_class(&name) else { return Err("invalid property name".into()) };
                if self.options.sets && self.flags.ignore_case {
                    class.fold_all();
                }
                return Ok(Ok(if c == 'P' { self.complement(&class) } else { class }));
            }
            't' => 9,
            'n' => 10,
            'v' => 11,
            'f' => 12,
            'r' => 13,
            '0' if !self.peek().is_some_and(|c| c.is_ascii_digit()) => 0,
            '0'..='7' if !unicode => {
                let mut v = c as u32 - 48;
                let more = if v < 4 { 2 } else { 1 };
                for _ in 0..more {
                    let Some(d) = self.peek().and_then(|c| c.to_digit(8)) else { break };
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
                Some(l) if inside && !unicode && (l.is_ascii_digit() || l == '_') => {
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
            'u' => match self.code_point(unicode) {
                Some(v) => v,
                None if unicode => return Err("invalid Unicode escape".into()),
                None => raw,
            },
            c if unicode && !"^$\\.*+?()[]{}|/".contains(c) => return Err("invalid escape".into()),
            _ => raw,
        }))
    }

    fn class(&mut self) -> Result<Class> {
        let mut out = Class { negated: self.eat('^'), ..Default::default() };
        loop {
            let Some(c) = self.peek() else { return Err("unterminated character class".into()) };
            if c == ']' && self.src[self.pos] == ']' as u32 {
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
        let Some(c) = self.src.get(self.pos).copied() else { return Err("unterminated character class".into()) };
        self.pos += 1;
        if c != '\\' as u32 {
            return Ok(Err(c));
        }
        if self.eat('b') {
            return Ok(Err(8));
        }
        if self.options.unicode && self.eat('-') {
            return Ok(Err(45));
        }
        self.class_escape(true)
    }

    // ---- Sets of the flag `v` ----

    /// Everything that is not in it. Without case only folded characters count.
    fn complement(&self, c: &Class) -> Class {
        let mut out = c.invert();
        if self.options.sets && self.flags.ignore_case {
            let mut all = Class::of(vec![(0, 0x10_FFFF)]);
            all.fold_all();
            out = out.both(&all);
        }
        out
    }

    /// What follows `[`.
    fn nested_set(&mut self) -> Result<Set> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("too much nesting".into());
        }
        let negated = self.eat('^');
        let mut out = Set::default();
        let mut first = true;
        // Whether `--` or `&&` stands between the parts.
        let mut kind = None;
        loop {
            if self.eat(']') {
                break;
            }
            if self.pos >= self.src.len() {
                return Err("unterminated character class".into());
            }
            let op = ["--", "&&"].into_iter().find(|o| self.starts(o));
            if let Some(op) = op {
                if first || kind.is_some_and(|k| k != Some(op)) {
                    return Err("invalid set operation".into());
                }
                kind = Some(Some(op));
                self.pos += 2;
                if op == "&&" && self.starts("&") {
                    return Err("invalid set operation".into());
                }
                let (other, _) = self.operand()?;
                out = if op == "--" { out.minus(&other) } else { out.and(&other) };
                continue;
            }
            if let Some(Some(_)) = kind {
                return Err("invalid set operation".into());
            }
            let (one, single) = self.operand()?;
            if let Some(a) = single.filter(|_| self.starts("-") && !self.starts("--")) {
                self.pos += 1;
                match self.operand()? {
                    (_, Some(b)) if a <= b => {
                        out.chars.add(a, b);
                        if self.flags.ignore_case {
                            out.chars.fold_all();
                        }
                    }
                    _ => return Err("invalid range in character class".into()),
                }
                (first, kind) = (false, Some(None));
                continue;
            }
            if !first {
                kind = Some(None);
            }
            first = false;
            out.chars.ranges.extend(one.chars.ranges);
            out.chars.finish();
            out.texts.extend(one.texts);
        }
        self.depth -= 1;
        out.chars.finish();
        if negated {
            if !out.texts.is_empty() {
                return Err("negated character class may contain strings".into());
            }
            out.chars = self.complement(&out.chars);
        }
        Ok(out)
    }

    /// A part of a set, and the character if it is only one.
    fn operand(&mut self) -> Result<(Set, Option<u32>)> {
        let single = |s: &Self, c: u32| {
            let c = if s.flags.ignore_case { fold(c, true) } else { c };
            Set { chars: Class::of(vec![(c, c)]), texts: Vec::new() }
        };
        if self.eat('[') {
            return Ok((self.nested_set()?, None));
        }
        if self.starts("\\q{") {
            self.pos += 3;
            let mut out = Set::default();
            let mut text = Vec::new();
            loop {
                if self.eat('|') || self.starts("}") {
                    let text = std::mem::take(&mut text);
                    match &text[..] {
                        [c] => out.chars.add(*c, *c),
                        _ => out.texts.push(text),
                    }
                    if self.eat('}') {
                        out.chars.finish();
                        return Ok((out, None));
                    }
                    continue;
                }
                let c = self.set_character()?;
                text.push(if self.flags.ignore_case { fold(c, true) } else { c });
            }
        }
        if self.starts("\\p") {
            let start = self.pos;
            self.pos += 1;
            if let Some(mut s) = self.sequences()? {
                if self.flags.ignore_case {
                    s.chars.fold_all();
                    s.texts.iter_mut().flatten().for_each(|c| *c = fold(*c, true));
                }
                return Ok((s, None));
            }
            self.pos = start;
        }
        if self.starts("\\") && !self.starts("\\b") {
            let start = self.pos;
            self.pos += 1;
            let is_set = self.peek().is_some_and(|c| "dDsSwWpP".contains(c));
            if is_set && let Ok(mut c) = self.class_escape(true)? {
                if self.flags.ignore_case {
                    c.fold_all();
                }
                c.finish();
                return Ok((Set { chars: c, texts: Vec::new() }, None));
            }
            self.pos = start;
        }
        let c = self.set_character()?;
        Ok((single(self, c), Some(c)))
    }

    fn set_character(&mut self) -> Result<u32> {
        let Some(c) = self.src.get(self.pos).copied() else { return Err("unterminated character class".into()) };
        let ch = char::from_u32(c).unwrap_or('\u{FFFD}');
        self.pos += 1;
        if ch == '\\' {
            let Some(next) = self.peek() else { return Err("\\ at end of pattern".into()) };
            if next == 'b' {
                self.pos += 1;
                return Ok(8);
            }
            if "&-!#%,:;<=>@`~".contains(next) {
                self.pos += 1;
                return Ok(next as u32);
            }
            return self.class_escape(true)?.map_or_else(Ok, |_| Err("invalid character class".into()));
        }
        let double = self.src.get(self.pos) == Some(&c) && "&!#$%*+,.:;<=>?@^`~".contains(ch);
        if double || "()[]{}/-|".contains(ch) {
            return Err("invalid character in character class".into());
        }
        Ok(c)
    }
}

impl Set {
    fn minus(self, other: &Set) -> Set {
        let texts = self.texts.into_iter().filter(|t| !other.texts.contains(t)).collect();
        Set { chars: self.chars.without(&other.chars), texts }
    }

    fn and(self, other: &Set) -> Set {
        let texts = self.texts.into_iter().filter(|t| other.texts.contains(t)).collect();
        Set { chars: self.chars.both(&other.chars), texts }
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
        let unicode = self.program.options.unicode;
        Some(match n {
            Node::Char(c, true) => Op::CharOfAnyCase(*c, unicode),
            Node::Char(c, false) => Op::Char(*c),
            Node::Any(all) => Op::Any(*all),
            Node::Class(c) => Op::Class(self.class(c.clone())),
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
            Node::Start(m) => drop(self.emit(Op::Start(*m))?),
            Node::End(m) => drop(self.emit(Op::End(*m))?),
            Node::Boundary(b, more) => drop(self.emit(Op::Boundary(*b, *more))?),
            Node::Back(n, i) => drop(self.emit(Op::Back(*n, *i))?),
            Node::NamedBack(name, i) => {
                let all: Vec<u32> = self.program.names.iter().filter(|n| n.0 == *name).map(|n| n.1).collect();
                // At most one of them has something.
                let mut ends = Vec::new();
                for (k, group) in all.iter().enumerate() {
                    if k + 1 == all.len() {
                        self.emit(Op::Back(*group, *i))?;
                        break;
                    }
                    let skip = self.emit(Op::Unless(0, 0))?;
                    self.emit(Op::Back(*group, *i))?;
                    ends.push(self.emit(Op::Jump(0))?);
                    self.program.ops[skip] = Op::Unless(*group, self.here());
                }
                let here = self.here();
                ends.into_iter().for_each(|e| self.program.ops[e] = Op::Jump(here));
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
            Node::Char(..) | Node::Any(_) | Node::Class(_) => {}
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
                let mark = if may_be_empty(body) { Some(self.register()) } else { None };
                if let Some(m) = mark {
                    self.emit(Op::Mark(m))?;
                }
                clear(self)?;
                self.node(body)?;
                if let Some(m) = mark {
                    // Matching nothing is the same as not matching.
                    self.emit(Op::Progress(m))?;
                }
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

/// Only looks for mistakes.
pub fn check(source: &str, flags: &str) -> Result<()> {
    let options = Options::parse(flags).ok_or("invalid flags")?;
    let src: Vec<u32> = if options.unicode {
        source.chars().map(u32::from).collect()
    } else {
        source.encode_utf16().map(u32::from).collect()
    };
    parse(&src, options).map(drop)
}

/// The tree, how many groups there are and what they are called.
type Parsed = (Node, u32, Vec<(String, u32)>);

fn parse(src: &[u32], options: Options) -> Result<Parsed> {
    let (total_groups, has_names) = count_groups(src);
    let mut p = Parser {
        src,
        pos: 0,
        options,
        groups: 0,
        names: Vec::new(),
        places: Vec::new(),
        place: Vec::new(),
        alternatives: 0,
        has_names,
        depth: 0,
        total_groups,
        flags: Flags { ignore_case: options.ignore_case, multiline: options.multiline, dot_all: options.dot_all },
        references: Vec::new(),
    };
    let node = p.either()?;
    if p.pos < src.len() {
        return Err("unmatched )".into());
    }
    if p.references.iter().any(|r| !p.names.iter().any(|n| n.0 == *r)) {
        return Err("invalid named capture referenced".into());
    }
    Ok((node, p.groups + 1, p.names))
}

impl Program {
    pub fn compile(source: &[u16], options: Options) -> Result<Program> {
        let src = characters(source, options.unicode);
        let (node, groups, names) = parse(&src, options)?;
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
        {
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
        self.anchored = self.ops[skip] == Op::Start(false) && !self.options.sticky;
        let (mut todo, mut seen, mut set) = (vec![0u32], vec![false; self.ops.len()], 0u128);
        while let Some(pc) = todo.pop() {
            if std::mem::replace(&mut seen[pc as usize], true) {
                continue;
            }
            let op = self.ops[pc as usize];
            match op {
                Op::Char(_) | Op::CharOfAnyCase(..) | Op::Class(_) => set |= self.ascii_of(op),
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
                Op::Save(_) | Op::Start(_) | Op::Boundary(..) | Op::Clear(..) | Op::CounterStart(_) | Op::Mark(_) => {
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
        if self.options.unicode && m.before(at).is_some() && m.is_inside(at) {
            // In the middle of a character: it counts as a whole.
            at -= 1;
        }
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

    /// Whether a position is between the two halves of a pair.
    fn is_inside(&self, at: usize) -> bool {
        at > 0 && self.next(at - 1).is_some_and(|n| n.1 == 2)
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
        match op {
            Op::Char(x) => c == x,
            Op::CharOfAnyCase(x, unicode) => c == x || fold(c, unicode) == x,
            Op::Any(all) => all || !is_line_end(c),
            Op::Class(i) => {
                let class = &self.p.classes[i as usize];
                class.has(c) != class.negated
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
                Op::Char(_) | Op::CharOfAnyCase(..) | Op::Any(_) | Op::Class(_) => match self.one(op, at, back) {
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
                Op::Start(lines) => at == 0 || lines && is_line_end(u32::from(self.text[at - 1])),
                Op::End(lines) => at == self.text.len() || lines && is_line_end(u32::from(self.text[at])),
                Op::Boundary(want, more) => {
                    let is = |c: u32| is_word(c) || more && matches!(c, 0x17F | 0x212A);
                    let word = |i: Option<usize>| i.and_then(|i| self.text.get(i)).is_some_and(|c| is(u32::from(*c)));
                    (word(at.checked_sub(1)) != word(Some(at))) == want
                }
                Op::Unless(n, target) => {
                    let n = n as usize * 2;
                    if self.saved[n].is_none() || self.saved[n + 1].is_none() {
                        pc = target;
                    }
                    true
                }
                Op::Back(n, ignore_case) => {
                    let n = n as usize * 2;
                    match (self.saved[n], self.saved[n + 1]) {
                        (Some(a), Some(b)) => match self.same(a, b, at, back, ignore_case) {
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
    fn same(&self, a: usize, b: usize, at: usize, back: bool, ignore_case: bool) -> Option<usize> {
        let n = b - a;
        let start = if back { at.checked_sub(n)? } else { at };
        let other = self.text.get(start..start + n)?;
        let own = &self.text[a..b];
        let equal = if !ignore_case {
            own == other
        } else if self.p.options.unicode {
            let folded = |t: &[u16]| characters(t, true).into_iter().map(|c| fold(c, true)).collect::<Vec<_>>();
            folded(own) == folded(other)
        } else {
            own.iter().zip(other).all(|(x, y)| x == y || fold(u32::from(*x), false) == fold(u32::from(*y), false))
        };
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
