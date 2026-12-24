//! Selector parsing and matching.

use super::syntax::{is_name_char, scan_until};
use crate::dom::{Document, NodeId};
use crate::fast::FastHasher;
use crate::state::State;
use std::collections::HashSet;
use std::hash::Hasher;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    LaterSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pseudo {
    Before,
    After,
    /// The part of `<details>` below the summary.
    DetailsContent,
    /// Known to browsers but not rendered here. The selector stays valid, which
    /// matters for lists such as `*, ::before, ::backdrop { … }`.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum AttrOp {
    Exists,
    Equals,
    Word,
    Dash,
    Prefix,
    Suffix,
    Contains,
}

#[derive(Clone, Debug)]
enum Simple {
    Tag(Box<str>),
    Id(Box<str>),
    Class(Box<str>),
    Attr {
        name: Box<str>,
        op: AttrOp,
        value: Box<str>,
        ignore_case: bool,
    },
    Nth {
        a: i32,
        b: i32,
        from_end: bool,
        of_type: bool,
    },
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    Has(Vec<(Combinator, Selector)>),
    Root,
    /// The element a script searches in, or else the root.
    Scope,
    Empty,
    Link,
    Checked,
    Disabled(bool),
    /// The element with the shadow tree that the rule is in, if it matches.
    Host(Vec<Selector>),
    /// The host or anything above it matches.
    HostContext(Vec<Selector>),
    Hover,
    Focus,
    FocusVisible,
    FocusWithin,
    /// Valid, but needs state the engine does not have.
    Never,
}

/// What the selectors of a sheet look at, for finding out what a change of
/// the page may affect.
#[derive(Clone, Debug, Default)]
pub struct Traits {
    /// Neighbours, or the position among them.
    pub siblings: bool,
    /// Whatever is inside, by `:has()`.
    pub has: bool,
    pub attributes: HashSet<Box<str>>,
}

#[derive(Clone, Debug)]
pub struct Selector {
    /// Compounds from right to left; the combinator links each one to the
    /// compound on its right.
    parts: Vec<(Combinator, Vec<Simple>)>,
    pub specificity: u32,
    pub pseudo: Option<Pseudo>,
    pub reach: Reach,
    /// What has to be above a matching element.
    above: Above,
}

/// A set of names that may claim to have one that it has not.
#[derive(Clone, Copy, Debug, Default)]
pub struct Above([u64; 4]);

impl Above {
    fn add(&mut self, kind: u8, name: &str) {
        let mut h = FastHasher::default();
        h.write_u8(kind);
        h.write(name.as_bytes());
        let h = h.finish();
        for bit in [h & 255, h >> 8 & 255] {
            self.0[bit as usize / 64] |= 1 << (bit % 64);
        }
    }

    /// Everything around the children of `id`, if `self` is around `id`.
    pub fn inside(mut self, doc: &Document, id: NodeId) -> Above {
        self.add(b't', doc.tag(id).unwrap_or_default());
        if let Some(i) = doc.attr(id, "id") {
            self.add(b'#', i);
        }
        doc.attr(id, "class").iter().flat_map(|c| c.split_ascii_whitespace()).for_each(|c| self.add(b'.', c));
        self
    }

    fn has(&self, all: &Above) -> bool {
        self.0.iter().zip(all.0).all(|(a, b)| a & b == b)
    }
}

/// Rules may reach across the border of a shadow tree.
#[derive(Clone, Debug, Default)]
pub enum Reach {
    #[default]
    Own,
    /// To the host, from its shadow tree.
    Host,
    /// To what lies in a slot, from the tree of the slot.
    Slotted(Vec<Selector>),
    /// Into the shadow tree of an element, to its parts of these names.
    Part(Vec<Box<str>>),
}

/// The most selective feature of the rightmost compound; rules are bucketed by it.
pub enum Key<'a> {
    Id(&'a str),
    Class(&'a str),
    Tag(&'a str),
    Any,
}

/// Parses a selector list. Invalid lists yield `None`, as the whole rule is dropped.
pub fn parse_list(src: &str) -> Option<Vec<Selector>> {
    list(src, 0, false)
}

fn list(src: &str, depth: u32, forgiving: bool) -> Option<Vec<Selector>> {
    if depth > 8 {
        return None;
    }
    let mut out = Vec::new();
    let mut pos = 0;
    loop {
        let end = scan_until(src, pos, b",");
        match (Parser { src: src[pos..end].trim(), pos: 0, depth, reach: Reach::Own }).selector() {
            Some(s) => out.push(s),
            None if forgiving => {}
            None => return None,
        }
        if end >= src.len() {
            return Some(out);
        }
        pos = end + 1;
    }
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: u32,
    reach: Reach,
}

const ID: u32 = 1 << 20;
const CLASS: u32 = 1 << 10;
const TAG: u32 = 1;

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        if hit {
            self.pos += c.len_utf8();
        }
        hit
    }

    fn skip_space(&mut self) -> bool {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn name(&mut self) -> Option<String> {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if is_name_char(c) {
                s.push(c);
                self.pos += c.len_utf8();
            } else if c == '\\' {
                self.pos += 1;
                let hex: String = self.src[self.pos..].chars().take(6).take_while(char::is_ascii_hexdigit).collect();
                if hex.is_empty() {
                    let c = self.peek()?;
                    s.push(c);
                    self.pos += c.len_utf8();
                } else {
                    self.pos += hex.len();
                    if self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                        self.pos += 1;
                    }
                    s.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)?);
                }
            } else {
                break;
            }
        }
        (!s.is_empty()).then_some(s)
    }

    /// Contents of the parenthesis that starts here.
    fn argument(&mut self) -> Option<&'a str> {
        if !self.eat('(') {
            return None;
        }
        let end = scan_until(self.src, self.pos, b")");
        let arg = &self.src[self.pos..end];
        self.pos = (end + 1).min(self.src.len());
        Some(arg.trim())
    }

    fn selector(&mut self) -> Option<Selector> {
        let mut parts: Vec<(Combinator, Vec<Simple>)> = Vec::new();
        let mut specificity = 0u32;
        let mut pseudo = None;
        loop {
            self.skip_space();
            if !matches!(self.reach, Reach::Own) {
                return None; // nothing can be inside of a part
            }
            let compound = self.compound(&mut specificity, &mut pseudo)?;
            parts.push((Combinator::Descendant, compound));
            let spaced = self.skip_space();
            let comb = match self.peek() {
                None => break,
                Some('>') => Combinator::Child,
                Some('+') => Combinator::NextSibling,
                Some('~') => Combinator::LaterSibling,
                _ if spaced => Combinator::Descendant,
                _ => return None,
            };
            if pseudo.is_some_and(|p| p != Pseudo::Other) {
                return None; // nothing can follow a pseudo-element
            }
            if comb != Combinator::Descendant {
                self.pos += 1;
            }
            // Stored on the left compound: it is the one looked up through it.
            parts.last_mut()?.0 = comb;
        }
        parts.reverse();
        let mut reach = std::mem::take(&mut self.reach);
        if matches!(reach, Reach::Own) && parts[0].1.iter().any(Simple::is_host) {
            reach = Reach::Host;
        }
        let mut above = Above::default();
        for (comb, simple) in parts.iter().skip(1) {
            match comb {
                Combinator::Descendant | Combinator::Child => {}
                // Further left are neighbours, or what is above neighbours,
                // which is above this one as well.
                Combinator::NextSibling | Combinator::LaterSibling => continue,
            }
            for s in simple {
                match s {
                    Simple::Tag(t) => above.add(b't', t),
                    Simple::Id(i) => above.add(b'#', i),
                    Simple::Class(c) => above.add(b'.', c),
                    _ => {}
                }
            }
        }
        Some(Selector { parts, specificity, pseudo, reach, above })
    }

    fn compound(&mut self, spec: &mut u32, pseudo: &mut Option<Pseudo>) -> Option<Vec<Simple>> {
        let start = self.pos;
        let mut out = Vec::new();
        if !self.eat('*')
            && let Some(n) = self.name()
        {
            out.push(Simple::Tag(n.to_ascii_lowercase().into()));
            *spec += TAG;
        }
        // Namespaced type selectors are treated as their local name.
        if self.peek() == Some('|') && !self.src[self.pos..].starts_with("|=") {
            self.pos += 1;
            out.clear();
            if !self.eat('*') {
                out.push(Simple::Tag(self.name()?.to_ascii_lowercase().into()));
            }
        }
        loop {
            match self.peek() {
                Some('#') => {
                    self.pos += 1;
                    out.push(Simple::Id(self.name()?.into()));
                    *spec += ID;
                }
                Some('.') => {
                    self.pos += 1;
                    out.push(Simple::Class(self.name()?.into()));
                    *spec += CLASS;
                }
                Some('[') => {
                    out.push(self.attribute()?);
                    *spec += CLASS;
                }
                Some(':') => {
                    self.pos += 1;
                    if self.eat(':') {
                        *spec += TAG;
                        if self.src[self.pos..].starts_with("slotted(") {
                            self.pos += "slotted".len();
                            let inner = list(self.argument()?, self.depth + 1, false)?;
                            *spec += inner.iter().map(|s| s.specificity).max().unwrap_or(0);
                            self.reach = Reach::Slotted(inner);
                        } else if self.src[self.pos..].starts_with("part(") {
                            self.pos += "part".len();
                            let names = self.argument()?.split_ascii_whitespace().map(Into::into).collect();
                            self.reach = Reach::Part(names);
                        } else {
                            *pseudo = Some(self.pseudo_element()?);
                        }
                    } else {
                        self.pseudo_class(&mut out, spec, pseudo)?;
                    }
                }
                _ => break,
            }
        }
        (self.pos > start).then_some(out)
    }

    fn pseudo_element(&mut self) -> Option<Pseudo> {
        match self.name()?.to_ascii_lowercase().as_str() {
            "before" => Some(Pseudo::Before),
            "after" => Some(Pseudo::After),
            "details-content" => Some(Pseudo::DetailsContent),
            "cue"
            | "highlight"
            | "view-transition-group"
            | "view-transition-old"
            | "view-transition-new"
            | "view-transition-image-pair" => {
                self.argument();
                Some(Pseudo::Other)
            }
            "backdrop"
            | "marker"
            | "placeholder"
            | "selection"
            | "first-line"
            | "first-letter"
            | "file-selector-button"
            | "view-transition"
            | "grammar-error"
            | "spelling-error" => Some(Pseudo::Other),
            // The standard makes every `-webkit-` pseudo-element valid.
            n if n.starts_with("-webkit-") => Some(Pseudo::Other),
            _ => None,
        }
    }

    fn attribute(&mut self) -> Option<Simple> {
        self.pos += 1;
        self.skip_space();
        let name = self.name()?.to_ascii_lowercase().into();
        self.skip_space();
        let op = match self.peek()? {
            ']' => {
                self.pos += 1;
                return Some(Simple::Attr { name, op: AttrOp::Exists, value: "".into(), ignore_case: false });
            }
            '=' => AttrOp::Equals,
            '~' => AttrOp::Word,
            '|' => AttrOp::Dash,
            '^' => AttrOp::Prefix,
            '$' => AttrOp::Suffix,
            '*' => AttrOp::Contains,
            _ => return None,
        };
        self.pos += 1;
        if op != AttrOp::Equals && !self.eat('=') {
            return None;
        }
        self.skip_space();
        let value = match self.peek()? {
            q @ ('"' | '\'') => {
                self.pos += 1;
                let mut s = String::new();
                loop {
                    let c = self.peek()?;
                    self.pos += c.len_utf8();
                    match c {
                        _ if c == q => break,
                        '\\' => {
                            let c = self.peek()?;
                            self.pos += c.len_utf8();
                            s.push(c);
                        }
                        _ => s.push(c),
                    }
                }
                s
            }
            _ => self.name()?,
        };
        self.skip_space();
        // `type` values compare case-insensitively in HTML.
        let ignore_case = self.eat('i') || self.eat('I') || &*name == "type";
        let _ = self.eat('s');
        self.skip_space();
        self.eat(']').then_some(Simple::Attr { name, op, value: value.into(), ignore_case })
    }

    fn pseudo_class(&mut self, out: &mut Vec<Simple>, spec: &mut u32, pseudo: &mut Option<Pseudo>) -> Option<()> {
        let name = self.name()?.to_ascii_lowercase();
        let nth = |a, b, from_end, of_type| Simple::Nth { a, b, from_end, of_type };
        let simple = match name.as_str() {
            "before" | "after" | "first-line" | "first-letter" => {
                *pseudo = Some(match name.as_str() {
                    "before" => Pseudo::Before,
                    "after" => Pseudo::After,
                    _ => Pseudo::Other,
                });
                *spec += TAG;
                return Some(());
            }
            "hover" => Simple::Hover,
            "focus" => Simple::Focus,
            "focus-visible" => Simple::FocusVisible,
            "focus-within" => Simple::FocusWithin,
            "root" => Simple::Root,
            "host" => {
                let inner = match self.peek() {
                    Some('(') => list(self.argument()?, self.depth + 1, false)?,
                    _ => Vec::new(),
                };
                *spec += inner.iter().map(|s| s.specificity).max().unwrap_or(0);
                Simple::Host(inner)
            }
            "host-context" => Simple::HostContext(list(self.argument()?, self.depth + 1, false)?),
            "scope" => Simple::Scope,
            "empty" => Simple::Empty,
            "link" | "any-link" | "-webkit-any-link" => Simple::Link,
            "checked" => Simple::Checked,
            "disabled" => Simple::Disabled(true),
            "enabled" => Simple::Disabled(false),
            "first-child" => nth(0, 1, false, false),
            "last-child" => nth(0, 1, true, false),
            "first-of-type" => nth(0, 1, false, true),
            "last-of-type" => nth(0, 1, true, true),
            "only-child" | "only-of-type" => {
                let of_type = name == "only-of-type";
                out.push(nth(0, 1, false, of_type));
                nth(0, 1, true, of_type)
            }
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                let (a, b) = an_plus_b(self.argument()?)?;
                nth(a, b, name.contains("last"), name.ends_with("type"))
            }
            "not" | "is" | "where" | "matches" | "-webkit-any" | "-moz-any" => {
                let inner = list(self.argument()?, self.depth + 1, name != "not")?;
                if name != "where" {
                    *spec += inner.iter().map(|s| s.specificity).max().unwrap_or(0);
                }
                out.push(if name == "not" { Simple::Not(inner) } else { Simple::Is(inner) });
                return Some(());
            }
            "has" => {
                let arg = self.argument()?;
                let mut inner = Vec::new();
                let mut pos = 0;
                while pos < arg.len() {
                    let end = scan_until(arg, pos, b",");
                    let s = arg[pos..end].trim();
                    let (c, s) = match s.as_bytes().first()? {
                        b'>' => (Combinator::Child, &s[1..]),
                        b'+' => (Combinator::NextSibling, &s[1..]),
                        b'~' => (Combinator::LaterSibling, &s[1..]),
                        _ => (Combinator::Descendant, s),
                    };
                    inner.push((
                        c,
                        Parser { src: s.trim(), pos: 0, depth: self.depth + 1, reach: Reach::Own }.selector()?,
                    ));
                    pos = end + 1;
                }
                *spec += inner.iter().map(|(_, s)| s.specificity).max().unwrap_or(0);
                out.push(Simple::Has(inner));
                return Some(());
            }
            "active" | "target" | "visited" | "indeterminate" | "invalid" | "user-invalid" | "autofill"
            | "-webkit-autofill" | "placeholder-shown" | "open" | "default" | "playing" | "paused" => Simple::Never,
            "fullscreen" | "-webkit-full-screen" | "modal" | "popover-open" => {
                let name = match name.as_str() {
                    "modal" => "data-fastshark-modal",
                    "popover-open" => "data-fastshark-popover",
                    _ => "data-fastshark-fullscreen",
                };
                Simple::Attr { name: name.into(), op: AttrOp::Exists, value: "".into(), ignore_case: false }
            }
            "required" => {
                Simple::Attr { name: "required".into(), op: AttrOp::Exists, value: "".into(), ignore_case: false }
            }
            "valid" | "optional" | "read-write" | "read-only" | "defined" | "in-range" => Simple::Not(Vec::new()),
            "lang" | "dir" => {
                self.argument()?;
                Simple::Never
            }
            _ => return None,
        };
        out.push(simple);
        *spec += CLASS;
        Some(())
    }
}

fn an_plus_b(s: &str) -> Option<(i32, i32)> {
    let s: String = s.split(" of ").next()?.chars().filter(|c| !c.is_whitespace()).collect();
    let s = s.to_ascii_lowercase();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let num = |t: &str| t.strip_prefix('+').unwrap_or(t).parse::<i32>().ok();
    let Some((a, b)) = s.split_once('n') else { return Some((0, num(&s)?)) };
    let a = match a {
        "" | "+" => 1,
        "-" => -1,
        _ => num(a)?,
    };
    Some((a, if b.is_empty() { 0 } else { num(b)? }))
}

impl Selector {
    pub fn key(&self) -> Key<'_> {
        let mut best = Key::Any;
        for s in &self.parts[0].1 {
            match s {
                Simple::Id(i) => return Key::Id(i),
                Simple::Class(c) if !matches!(best, Key::Class(_)) => best = Key::Class(c),
                Simple::Tag(t) if matches!(best, Key::Any) => best = Key::Tag(t),
                _ => {}
            }
        }
        best
    }

    /// Whether hovering or focusing `node` could change what this matches.
    pub fn reacts_to(&self, doc: &Document, node: NodeId) -> bool {
        self.parts.iter().any(|(_, simple)| {
            let state = State::default();
            simple.iter().any(Simple::is_dynamic)
                && simple.iter().filter(|s| !s.is_dynamic()).all(|s| s.matches(doc, node, &state))
        })
    }

    /// Notes what else than the element and those around it matters.
    pub fn traits(&self, t: &mut Traits) {
        t.siblings |= self.parts.iter().any(|(c, _)| matches!(c, Combinator::NextSibling | Combinator::LaterSibling));
        for s in self.parts.iter().flat_map(|(_, s)| s) {
            match s {
                Simple::Attr { name, .. } => drop(t.attributes.insert(name.clone())),
                Simple::Nth { .. } | Simple::Empty => t.siblings = true,
                Simple::Not(l) | Simple::Is(l) | Simple::Host(l) | Simple::HostContext(l) => {
                    l.iter().for_each(|s| s.traits(t));
                }
                Simple::Has(l) => {
                    t.has = true;
                    l.iter().for_each(|(_, s)| s.traits(t));
                }
                _ => {}
            }
        }
    }

    /// Whether it is worth a closer look, given what is above the element.
    pub fn may_match(&self, around: &Above) -> bool {
        around.has(&self.above)
    }

    pub fn is_dynamic(&self) -> bool {
        self.parts.iter().any(|(_, s)| s.iter().any(Simple::is_dynamic))
    }

    pub fn matches(&self, doc: &Document, node: NodeId, state: &State) -> bool {
        self.matches_from(doc, node, 0, None, state)
    }

    /// For rules of a shadow tree: whether they mean its host, `node`.
    pub fn matches_host(&self, doc: &Document, node: NodeId, state: &State) -> bool {
        self.parts.len() == 1 && self.is_host(0, doc, node, state)
    }

    fn is_host(&self, i: usize, doc: &Document, node: NodeId, state: &State) -> bool {
        let simple = &self.parts[i].1;
        // The host has no other features in there, not even a name.
        !simple.is_empty() && simple.iter().all(|s| s.matches_host(doc, node, state))
    }

    /// `limit` stops ancestor walks, used for `:has()` arguments.
    fn matches_from(&self, doc: &Document, node: NodeId, i: usize, limit: Option<NodeId>, state: &State) -> bool {
        if !self.parts[i].1.iter().all(|s| s.matches(doc, node, state)) {
            return false;
        }
        let Some((comb, _)) = self.parts.get(i + 1) else { return true };
        // Above the top of a shadow tree there is only its host.
        let host_above = |n: NodeId| {
            let host = doc.parent(n).and_then(|p| doc.host(p)).filter(|_| limit.is_none() && doc.has_shadows());
            host.is_some_and(|h| i + 2 == self.parts.len() && self.is_host(i + 1, doc, h, state))
        };
        let next = |n: NodeId| self.matches_from(doc, n, i + 1, limit, state);
        match comb {
            Combinator::Child => {
                doc.parent_element(node).filter(|p| Some(*p) != limit).is_some_and(next) || host_above(node)
            }
            Combinator::NextSibling => doc.prev_element(node).is_some_and(next),
            Combinator::Descendant => {
                let mut top = node;
                std::iter::successors(doc.parent_element(node), |n| doc.parent_element(*n))
                    .take_while(|p| Some(*p) != limit)
                    .inspect(|p| top = *p)
                    .any(next)
                    || doc.has_shadows() && host_above(top)
            }
            Combinator::LaterSibling => {
                std::iter::successors(doc.prev_element(node), |n| doc.prev_element(*n)).any(next)
            }
        }
    }
}

/// Whether `inner` is `node` or lies inside it.
fn contains(doc: &Document, node: NodeId, inner: Option<NodeId>) -> bool {
    std::iter::successors(inner, |n| doc.up(*n)).any(|n| n == node)
}

pub fn has_class(classes: &str, class: &str) -> bool {
    classes.split_ascii_whitespace().any(|c| c == class)
}

impl Simple {
    fn is_host(&self) -> bool {
        match self {
            Simple::Host(_) | Simple::HostContext(_) => true,
            Simple::Is(l) => l.iter().any(|s| s.parts[0].1.iter().any(Simple::is_host)),
            _ => false,
        }
    }

    fn matches_host(&self, doc: &Document, node: NodeId, state: &State) -> bool {
        match self {
            Simple::Host(l) => l.is_empty() || l.iter().any(|s| s.matches(doc, node, state)),
            Simple::HostContext(l) => {
                doc.upwards(node).any(|n| doc.is_element(n) && l.iter().any(|s| s.matches(doc, n, state)))
            }
            Simple::Is(l) => l.iter().any(|s| s.matches_host(doc, node, state)),
            Simple::Not(l) => !l.iter().any(|s| s.matches_host(doc, node, state)),
            _ => false,
        }
    }

    fn is_dynamic(&self) -> bool {
        match self {
            Simple::Hover | Simple::Focus | Simple::FocusVisible | Simple::FocusWithin => true,
            Simple::Not(l) | Simple::Is(l) | Simple::Host(l) | Simple::HostContext(l) => {
                l.iter().any(Selector::is_dynamic)
            }
            Simple::Has(l) => l.iter().any(|(_, s)| s.is_dynamic()),
            _ => false,
        }
    }

    fn matches(&self, doc: &Document, node: NodeId, state: &State) -> bool {
        match self {
            Simple::Tag(t) => doc.tag(node) == Some(t),
            Simple::Id(id) => doc.attr(node, "id") == Some(id),
            Simple::Class(c) => doc.attr(node, "class").is_some_and(|v| has_class(v, c)),
            Simple::Attr { name, op, value, ignore_case } => {
                let Some(v) = state.attr(doc, node, name) else { return false };
                if *ignore_case {
                    op.test(&v.to_ascii_lowercase(), &value.to_ascii_lowercase())
                } else {
                    op.test(v, value)
                }
            }
            Simple::Nth { a, b, from_end, of_type } => {
                let tag = doc.tag(node);
                let step = |n: &NodeId| if *from_end { doc.next_element(*n) } else { doc.prev_element(*n) };
                let before = std::iter::successors(step(&node), step).filter(|n| !of_type || doc.tag(*n) == tag);
                // `:first-child` and friends only need to know about one sibling.
                let index = if *a == 0 && *b == 1 { before.take(1).count() } else { before.count() } as i32 + 1;
                let d = index - b;
                if *a == 0 { d == 0 } else { d % a == 0 && d / a >= 0 }
            }
            Simple::Not(l) => !l.iter().any(|s| s.matches(doc, node, state)),
            Simple::Is(l) => l.iter().any(|s| s.matches(doc, node, state)),
            Simple::Has(l) => l.iter().any(|(comb, s)| match comb {
                Combinator::Descendant => {
                    doc.descendants(node).any(|n| doc.is_element(n) && s.matches_from(doc, n, 0, Some(node), state))
                }
                Combinator::Child => {
                    doc.children(node).any(|n| doc.is_element(n) && s.matches_from(doc, n, 0, Some(node), state))
                }
                Combinator::NextSibling => doc.next_element(node).is_some_and(|n| s.matches(doc, n, state)),
                Combinator::LaterSibling => std::iter::successors(doc.next_element(node), |n| doc.next_element(*n))
                    .any(|n| s.matches(doc, n, state)),
            }),
            Simple::Root => doc.parent(node) == Some(Document::ROOT),
            Simple::Scope => match state.scope {
                Some(s) => s == node,
                None => doc.parent(node) == Some(Document::ROOT),
            },
            Simple::Empty => doc.children(node).all(|c| doc.comment(c).is_some() || doc.text(c) == Some("")),
            Simple::Link => matches!(doc.tag(node), Some("a" | "area")) && doc.attr(node, "href").is_some(),
            Simple::Checked => {
                state.attr(doc, node, "checked").is_some() || state.attr(doc, node, "selected").is_some()
            }
            Simple::Disabled(want) => {
                let control =
                    matches!(doc.tag(node), Some("button" | "input" | "select" | "textarea" | "option" | "fieldset"));
                control && doc.attr(node, "disabled").is_some() == *want
            }
            Simple::Hover => contains(doc, node, state.hover),
            Simple::Focus => state.focus == Some(node),
            Simple::FocusVisible => {
                let is_text = || matches!(crate::state::control(doc, node), Some(crate::state::Control::Text { .. }));
                state.focus == Some(node) && (!state.by_mouse || is_text())
            }
            Simple::FocusWithin => contains(doc, node, state.focus),
            // Seen from the outside a host is like any other element.
            Simple::Host(_) | Simple::HostContext(_) | Simple::Never => false,
        }
    }
}

impl AttrOp {
    fn test(self, v: &str, want: &str) -> bool {
        match self {
            AttrOp::Exists => true,
            AttrOp::Equals => v == want,
            AttrOp::Word => !want.is_empty() && has_class(v, want),
            AttrOp::Dash => v.strip_prefix(want).is_some_and(|r| r.is_empty() || r.starts_with('-')),
            AttrOp::Prefix => !want.is_empty() && v.starts_with(want),
            AttrOp::Suffix => !want.is_empty() && v.ends_with(want),
            AttrOp::Contains => !want.is_empty() && v.contains(want),
        }
    }
}
