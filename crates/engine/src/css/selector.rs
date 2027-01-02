//! Selector parsing and matching.

use super::syntax::{is_name_char, scan_until};
use crate::dom::{Document, Mark, NodeId, Odd};
use crate::fast::FastHasher;
use crate::fast::{HashMap, HashSet};
use crate::state::{Filled, State};
use std::cell::RefCell;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, PoisonError};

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
    Placeholder,
    /// The groove of a slider.
    Track,
    Thumb,
    /// What a `<progress>` or `<meter>` fills, and how far it is.
    Bar,
    Filled,
    /// The button for choosing a file.
    Button,
    Swatch,
    /// The mark on a field that opens something.
    Opener,
    /// The mark of a list item.
    Marker,
    /// What lies between the page and a box on top of it.
    Backdrop,
    /// What the user has marked, for the page as a whole.
    Selection,
    FirstLetter,
    FirstLine,
    /// Text that a script marks, by the number of its name, see `name_of_highlight`.
    Highlight(u16),
    /// Known to browsers but not rendered here. The selector stays valid, which
    /// matters for lists such as `*, ::before, ::backdrop { … }`.
    Other,
}

impl Pseudo {
    /// `::highlight(name)`. Only so many names are known.
    pub fn highlight(name: &str) -> Pseudo {
        static NAMES: Mutex<Vec<Box<str>>> = Mutex::new(Vec::new());
        let mut all = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        let i = all.iter().position(|n| **n == *name).unwrap_or_else(|| {
            if all.len() < 4096 && name.len() < 1000 {
                all.push(name.into());
                all.len() - 1
            } else {
                usize::MAX
            }
        });
        u16::try_from(i).map_or(Pseudo::Other, Pseudo::Highlight)
    }

    /// One bit for each, so that a set of them is a number.
    pub fn bit(self) -> u32 {
        1 << self.number().min(31)
    }

    /// A different number for each.
    pub fn number(self) -> u32 {
        match self {
            Pseudo::Before => 0,
            Pseudo::After => 1,
            Pseudo::DetailsContent => 2,
            Pseudo::Placeholder => 3,
            Pseudo::Track => 4,
            Pseudo::Thumb => 5,
            Pseudo::Bar => 6,
            Pseudo::Filled => 7,
            Pseudo::Button => 8,
            Pseudo::Swatch => 9,
            Pseudo::Opener => 10,
            Pseudo::Other => 11,
            Pseudo::Marker => 12,
            Pseudo::Backdrop => 13,
            Pseudo::Selection => 14,
            Pseudo::FirstLetter => 15,
            Pseudo::FirstLine => 16,
            Pseudo::Highlight(n) => 17 + u32::from(n),
        }
    }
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
    Tag(Arc<str>),
    Id(Arc<str>),
    Class(Arc<str>),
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
    /// What was filled in is fine or not.
    Filled(Filled),
    Checked,
    Disabled(bool),
    /// The element with the shadow tree that the rule is in, if it matches.
    Host(Vec<Selector>),
    /// The host or anything above it matches.
    HostContext(Vec<Selector>),
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    /// The language of the element is one of these.
    Lang(Vec<String>),
    /// `:dir(rtl)`
    Dir(bool),
    /// A field that shows its placeholder.
    PlaceholderShown,
    ReadOnly(bool),
    /// Valid, but needs state the engine does not have.
    Never,
}

/// How far something reaches that selectors look at. The element itself:
pub const SELF: u8 = 1;
/// Everything inside of it,
pub const BELOW: u8 = 2;
/// the elements after it with the same parent,
pub const BESIDE: u8 = 4;
/// also with everything inside of them,
pub const BESIDE_BELOW: u8 = 8;
/// or what is around it, by `:has()`: see `Anchor`.
pub const AROUND: u8 = 16;

/// Something that a selector can look at, as a number. The same number for
/// different things only leads to unnecessary work.
pub fn feature(kind: u8, name: &str) -> u64 {
    let mut h = FastHasher::default();
    h.write_u8(kind);
    h.write(name.as_bytes());
    h.finish()
}

/// What the selectors of a sheet look at, for finding out what a change of
/// the page may affect.
#[derive(Clone, Debug, Default)]
pub struct Traits {
    /// Names of classes (`.`), identifiers (`#`), attributes (`[`) and states
    /// (`:`) with their reach.
    reach: HashMap<u64, u8>,
    /// Elements that depend on their neighbours, or on the place among them,
    /// by a class or tag of theirs.
    placed: HashMap<u64, u8>,
    /// The same for those with neither.
    any_placed: u8,
    anchors: Vec<Anchor>,
    /// Those that look down and those that look at their neighbours.
    down: Places,
    beside: Places,
    /// Parts of selectors that look at the mouse or the focus.
    states: Vec<Anchor>,
    pointed: Places,
    /// While reading what is inside of `:host()`.
    in_host: bool,
    /// Whom a selector means that looks at something further up, by a name that
    /// they must have. Only those need another look when that changes.
    below: HashMap<Cause, HashSet<u64>>,
    /// The name for the selector that is being read.
    subject: u64,
}

/// Why something may be different for what is inside of an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cause {
    /// This feature of it has changed,
    Feature(u64),
    /// or its place among its neighbours, which matters by this name.
    Placed(u64),
    /// Something else, but only for those with this name.
    Only(u64),
}

/// Stands for a name when there is none that all of them have.
pub const ANYONE: u64 = 0;

/// Which anchors an element may be, by a name that it must have.
#[derive(Clone, Debug, Default)]
struct Places {
    named: HashMap<u64, Vec<u32>>,
    any: Vec<u32>,
}

/// A part of a selector with `:has()`.
#[derive(Clone, Debug)]
struct Anchor {
    /// The part without that.
    like: Selector,
    reach: u8,
    /// It looks at the elements after it.
    is_beside: bool,
    /// It has to have a tree of its own.
    is_host: bool,
    /// What it looks for.
    features: HashSet<u64>,
    /// Only something with one of these can change whether it matches by coming
    /// or going.
    is_strict: bool,
    /// See `Traits::subject`.
    subject: u64,
}

impl Traits {
    pub fn add(&mut self, o: &Traits) {
        o.reach.iter().for_each(|(k, r)| *self.reach.entry(*k).or_default() |= r);
        o.placed.iter().for_each(|(k, r)| *self.placed.entry(*k).or_default() |= r);
        self.any_placed |= o.any_placed;
        self.anchors.extend(o.anchors.iter().cloned());
        self.states.extend(o.states.iter().cloned());
        o.below.iter().for_each(|(k, l)| self.below.entry(*k).or_default().extend(l));
    }

    /// Adds the names of those inside that `cause` may matter for. Returns
    /// false if that can be anyone.
    pub fn subjects(&self, cause: Cause, to: &mut HashSet<u64>) -> bool {
        match cause {
            Cause::Only(n) => _ = to.insert(n),
            c => to.extend(self.below.get(&c).into_iter().flatten()),
        }
        !to.contains(&ANYONE)
    }

    fn note_below(&mut self, cause: Cause, reach: u8) {
        if reach & (BELOW | BESIDE_BELOW) != 0 {
            self.below.entry(cause).or_default().insert(self.subject);
        }
    }

    /// The text of generated content comes from this attribute.
    pub fn shows(&mut self, attribute: &str) {
        *self.reach.entry(feature(b'[', attribute)).or_default() |= SELF;
    }

    pub fn of(&self, feature: u64) -> u8 {
        self.reach.get(&feature).copied().unwrap_or(0)
    }

    pub fn has_anchors(&self) -> bool {
        !self.anchors.is_empty()
    }

    pub fn depends_on_place(&self) -> bool {
        self.any_placed != 0 || !self.placed.is_empty()
    }

    /// What has to be looked at again when an element has other neighbours,
    /// and why.
    pub fn placed(&self, doc: &Document, id: NodeId, mut f: impl FnMut(u8, Cause)) {
        if self.any_placed != 0 {
            f(self.any_placed, Cause::Placed(ANYONE));
        }
        if !self.placed.is_empty() {
            names_of(doc, id, |n| {
                if let Some(r) = self.placed.get(&n) {
                    f(*r, Cause::Placed(n));
                }
            });
        }
    }

    /// Has to follow when all sheets are added.
    pub fn index(&mut self) {
        (self.down, self.beside, self.pointed) = Default::default();
        let all = self.anchors.iter().map(|a| (a, false)).zip(0..);
        let states = self.states.iter().map(|a| (a, true)).zip(0..);
        for ((a, is_state), i) in all.chain(states) {
            let name = a.like.parts[0].1.iter().find_map(|s| match s {
                Simple::Class(c) => Some(feature(b'.', c)),
                Simple::Id(c) => Some(feature(b'#', c)),
                Simple::Tag(c) => Some(feature(b't', c)),
                _ => None,
            });
            let to = match (is_state, a.is_beside) {
                (true, _) => &mut self.pointed,
                (_, true) => &mut self.beside,
                _ => &mut self.down,
            };
            name.map_or(&mut to.any, |n| to.named.entry(n).or_default()).push(i);
        }
    }

    /// What has to be looked at again when the mouse or the focus has come to
    /// `id` or has left it.
    pub fn pointed(&self, doc: &Document, id: NodeId) -> Vec<(u8, Cause)> {
        let (mut out, state) = (Vec::new(), State::default());
        let mut test = |l: &Vec<u32>| {
            for a in l.iter().map(|i| &self.states[*i as usize]) {
                if (!a.is_host || doc.shadow_root(id).is_some()) && a.like.may_be(doc, id, &state) {
                    out.push((a.reach, Cause::Only(a.subject)));
                }
            }
        };
        test(&self.pointed.any);
        names_of(doc, id, |f| self.pointed.named.get(&f).into_iter().for_each(&mut test));
        out
    }

    /// Elements whose `:has()` may look at one of `ids`, with the reach of each.
    /// `features` are what has changed there, or what has come or gone.
    pub fn around(&self, doc: &Document, ids: &[NodeId], features: Changed) -> Vec<(NodeId, u8, Cause)> {
        let (mut out, state) = (Vec::new(), State::default());
        let is_wanted = |a: &Anchor| match features {
            Changed::Feature(f) => a.features.contains(&f),
            Changed::Nodes(all) => !a.is_strict || a.features.iter().any(|f| all.contains(f)),
        };
        let wanted: Vec<bool> = self.anchors.iter().map(is_wanted).collect();
        if !wanted.contains(&true) {
            return out;
        }
        let mut look = |n: NodeId, places: &Places| {
            let mut test = |l: &Vec<u32>| {
                for a in l.iter().filter(|i| wanted[**i as usize]).map(|i| &self.anchors[*i as usize]) {
                    if (!a.is_host || doc.shadow_root(n).is_some()) && a.like.may_be(doc, n, &state) {
                        out.push((n, a.reach, Cause::Only(a.subject)));
                    }
                }
            };
            test(&places.any);
            if !places.named.is_empty() {
                names_of(doc, n, |f| places.named.get(&f).into_iter().for_each(&mut test));
            }
        };
        // Many changes have most of what is above them in common.
        let mut above = HashSet::default();
        for id in ids {
            for up in doc.upwards(*id).filter(|n| doc.is_element(*n)) {
                if !above.insert(up) {
                    break;
                }
                look(up, &self.down);
            }
        }
        if !(self.beside.any.is_empty() && self.beside.named.is_empty()) {
            let mut seen = HashSet::default();
            // Who has come or gone was a neighbour of what is inside.
            let inside = ids.iter().filter(|_| matches!(features, Changed::Nodes(_)));
            above.extend(inside.filter_map(|n| doc.last_child(*n)).collect::<Vec<_>>());
            for up in above {
                let mut next = Some(up);
                while let Some(n) = next.filter(|n| seen.insert(*n)) {
                    if doc.is_element(n) {
                        look(n, &self.beside);
                    }
                    next = doc.prev(n);
                }
            }
        }
        out
    }

    fn note_placed(&mut self, f: u64, reach: u8) {
        *self.placed.entry(f).or_default() |= reach;
        self.note_below(Cause::Placed(f), reach);
    }

    fn note(&mut self, kind: u8, name: &str, reach: u8, inside: &mut Option<HashSet<u64>>) {
        let f = feature(kind, name);
        match inside {
            Some(all) => {
                all.insert(f);
                *self.reach.entry(f).or_default() |= AROUND;
            }
            None => {
                *self.reach.entry(f).or_default() |= reach;
                self.note_below(Cause::Feature(f), reach);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Selector {
    /// Compounds from right to left; the combinator links each one to the
    /// compound on its right.
    parts: Vec<(Combinator, Vec<Simple>)>,
    pub specificity: u32,
    pub pseudo: Option<Pseudo>,
    pub reach: Reach,
    pub needs: Needs,
}

/// A set of names that may claim to have one that it has not.
#[derive(Clone, Copy, Debug, Default)]
pub struct Names([u64; 16]);

impl Names {
    pub fn add(&mut self, feature: u64) {
        self.0[feature as usize % 1024 / 64] |= 1 << (feature % 64);
    }

    /// Everything around the children of `id`, if `self` is around `id`.
    pub fn inside(mut self, doc: &Document, id: NodeId) -> Names {
        names_of(doc, id, |f| self.add(f));
        self
    }

    fn has<const N: usize>(&self, all: &[u16; N]) -> bool {
        all.iter().all(|n| *n == NOTHING || self.0[*n as usize / 64] >> (n % 64) & 1 == 1)
    }
}

fn is_beside_of(c: &Combinator) -> bool {
    matches!(c, Combinator::NextSibling | Combinator::LaterSibling)
}

/// See `Traits::around`.
#[derive(Clone, Copy)]
pub enum Changed<'a> {
    Feature(u64),
    /// Everything that `all_names_of` gives for the nodes.
    Nodes(&'a HashSet<u64>),
}

/// The names by which selectors can find an element.
pub fn all_names_of(doc: &Document, id: NodeId, mut f: impl FnMut(u64)) {
    if doc.is_element(id) {
        names_of(doc, id, &mut f);
        doc.attrs(id).for_each(|(n, _)| f(feature(b'[', n)));
    }
}

/// One bit for every name, of which several share one, and another that says
/// that somebody has looked. Two sets that have no bit in common have no name
/// in common.
pub const SEEN: u128 = 1 << 127;

pub fn mark(name: u64) -> u128 {
    1 << ((name >> 32) % 127)
}

/// All that `all_names_of` says, and their marks.
pub fn list_names(doc: &Document, id: NodeId) -> (u128, Box<[u64]>) {
    let mut all = Vec::new();
    all_names_of(doc, id, |n| all.push(n));
    (all.iter().fold(SEEN, |m, n| m | mark(*n)), all.into())
}

/// The names by which rules find an element: tag, id and classes.
pub fn names_of(doc: &Document, id: NodeId, mut f: impl FnMut(u64)) {
    f(feature(b't', doc.tag(id).unwrap_or_default()));
    if let Some(i) = doc.attr(id, "id") {
        f(feature(b'#', i));
    }
    doc.attr(id, "class").iter().flat_map(|c| c.split_ascii_whitespace()).for_each(|c| f(feature(b'.', c)));
}

const NOTHING: u16 = u16::MAX;

/// A few names without which a selector cannot match. Most rules that seem to
/// be about an element fail here, which takes no look at the rule.
#[derive(Clone, Copy, Debug)]
pub struct Needs {
    own: [u16; 2],
    above: [u16; 4],
}

impl Default for Needs {
    fn default() -> Needs {
        Needs { own: [NOTHING; 2], above: [NOTHING; 4] }
    }
}

impl Needs {
    pub fn met(&self, own: &Names, above: &Names) -> bool {
        own.has(&self.own) && above.has(&self.above)
    }
}

fn need<const N: usize>(all: &mut [u16; N], feature: u64) {
    if let Some(free) = all.iter_mut().find(|n| **n == NOTHING) {
        *free = (feature % 1024) as u16;
    }
}

/// The elements that such a change is shown with, see `views.js`.
pub const VIEW: &str = "fsview";
pub const VIEW_OLD: &str = "fsviewold";
pub const VIEW_NEW: &str = "fsviewnew";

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
    /// To what is shown while the page turns into another one.
    View(ViewPart),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewPart {
    /// The element that it is here, see `views.js`.
    pub tag: &'static str,
    /// `None`: all of them.
    pub name: Option<Box<str>>,
    pub classes: Vec<Box<str>>,
    /// There is no other one beside it.
    pub alone: bool,
}

/// Parses a selector list. Invalid lists yield `None`, as the whole rule is dropped.
/// The selectors of a rule inside of another one, whose own selectors are
/// `parents`. `&` stands for these; without it they are what is around.
pub fn nested(src: &str, parents: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < src.len() {
        let end = scan_until(src, pos, b",");
        let one = src[pos..end].trim();
        pos = end + 1;
        // Where `&` stands, but not in quotes.
        let (mut places, mut at) = (Vec::new(), 0);
        let mut quote = None;
        for (i, c) in one.bytes().enumerate().map(|(i, c)| (i, c as char)) {
            if i < at {
                continue;
            }
            match (quote, c) {
                (_, '\\') => at = i + 2,
                (Some(q), _) if c == q => quote = None,
                (None, '"' | '\'') => quote = Some(c),
                (None, '&') => places.push(i),
                _ => {}
            }
        }
        let is_relative = one.starts_with(['>', '+', '~']);
        let is_plain = match places[..] {
            [] => true,
            // Only at the very front it is the same as what it stands for.
            [0] => !one[1..].starts_with(|c: char| c.is_alphanumeric() || c == '&'),
            _ => false,
        };
        if is_plain && parents.len() * (out.len() + 1) < 5000 {
            for p in parents {
                out.push(if places.is_empty() { format!("{p} {one}") } else { format!("{p}{}", &one[1..]) });
            }
            continue;
        }
        let all = format!(":is({})", parents.join(","));
        let own = one.replace('&', &all);
        out.push(if is_relative { format!("{all} {own}") } else { own });
    }
    out
}

/// The parts of a list of selectors.
pub fn split(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < src.len() {
        let end = scan_until(src, pos, b",");
        out.push(src[pos..end].trim().to_string());
        pos = end + 1;
    }
    out
}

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
            out.shrink_to_fit();
            return Some(out);
        }
        pos = end + 1;
    }
}

thread_local! {
    static NAMES: RefCell<Option<HashSet<Arc<str>>>> = const { RefCell::new(None) };
}

/// While it lives, selectors share their names: a style sheet says the same
/// ones again and again.
pub struct Sharing;

impl Sharing {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Sharing {
        NAMES.with(|n| *n.borrow_mut() = Some(HashSet::default()));
        Sharing
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        NAMES.with(|n| *n.borrow_mut() = None);
    }
}

fn shared(name: &str) -> Arc<str> {
    NAMES.with(|n| {
        let mut n = n.borrow_mut();
        let Some(all) = n.as_mut() else { return name.into() };
        if let Some(s) = all.get(name) {
            return s.clone();
        }
        let s: Arc<str> = name.into();
        all.insert(s.clone());
        s
    })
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

    /// A name that does not begin like a number.
    fn ident(&mut self) -> Option<String> {
        let rest = &self.src.as_bytes()[self.pos..];
        let rest = rest.strip_prefix(b"-").unwrap_or(rest);
        if rest.first().is_none_or(|b| b.is_ascii_digit()) { None } else { self.name() }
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
                    s.push(from_hex(&hex));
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
        let mut needs = Needs::default();
        // The first of these is where the rule is looked up.
        let mut own: Vec<_> = parts[0].1.iter().filter_map(Simple::feature).collect();
        own.sort_by_key(|f| f.0);
        own.iter().skip(1).for_each(|f| need(&mut needs.own, f.1));
        let mut above = Vec::new();
        for (comb, simple) in parts.iter().skip(1) {
            match comb {
                Combinator::Descendant | Combinator::Child => {}
                // Further left are neighbours, or what is above neighbours,
                // which is above this one as well.
                Combinator::NextSibling | Combinator::LaterSibling => continue,
            }
            above.extend(simple.iter().filter_map(Simple::feature).filter(|f| f.0 < ATTRIBUTE));
        }
        above.sort_by_key(|f| f.0);
        above.iter().for_each(|f| need(&mut needs.above, f.1));
        parts.iter_mut().for_each(|p| p.1.shrink_to_fit());
        parts.shrink_to_fit();
        Some(Selector { parts, specificity, pseudo, reach, needs })
    }

    fn compound(&mut self, spec: &mut u32, pseudo: &mut Option<Pseudo>) -> Option<Vec<Simple>> {
        let start = self.pos;
        let mut out = Vec::new();
        if !self.eat('*')
            && let Some(n) = self.ident()
        {
            out.push(Simple::Tag(shared(&n.to_ascii_lowercase())));
            *spec += TAG;
        }
        // Namespaced type selectors are treated as their local name.
        if self.peek() == Some('|') && !self.src[self.pos..].starts_with("|=") {
            self.pos += 1;
            out.clear();
            if !self.eat('*') {
                out.push(Simple::Tag(shared(&self.name()?.to_ascii_lowercase())));
            }
        }
        loop {
            match self.peek() {
                Some('#') => {
                    self.pos += 1;
                    out.push(Simple::Id(shared(&self.ident()?)));
                    *spec += ID;
                }
                Some('.') => {
                    self.pos += 1;
                    out.push(Simple::Class(shared(&self.ident()?)));
                    *spec += CLASS;
                }
                Some('[') => {
                    out.push(self.attribute()?);
                    *spec += CLASS;
                }
                Some(':') if self.src[self.pos..].starts_with("::view-transition") => {
                    self.pos += 2;
                    self.reach = Reach::View(self.view_part(spec)?);
                }
                Some(':') => {
                    self.pos += 1;
                    if matches!(self.reach, Reach::View(_)) {
                        // The only thing that may be asked there.
                        let is_alone = self.name()?.eq_ignore_ascii_case("only-child");
                        let Reach::View(v) = &mut self.reach else { return None };
                        v.alone = is_alone;
                        *spec += CLASS;
                        if !is_alone {
                            return None;
                        }
                    } else if self.eat(':') {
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

    fn view_part(&mut self, spec: &mut u32) -> Option<ViewPart> {
        let tag = match self.name()?.to_ascii_lowercase().as_str() {
            "view-transition" => {
                *spec += TAG;
                return Some(ViewPart { tag: VIEW, name: None, classes: Vec::new(), alone: false });
            }
            "view-transition-group" => "fsviewgroup",
            "view-transition-image-pair" => "fsviewpair",
            "view-transition-old" => VIEW_OLD,
            "view-transition-new" => VIEW_NEW,
            _ => return None,
        };
        let all = self.argument()?.trim();
        let mut parts = all.split('.');
        let name = parts.next()?;
        let classes: Vec<Box<str>> = parts.map(Into::into).collect();
        let is_name = |n: &str| !n.is_empty() && !n.contains(|c: char| c.is_whitespace() || "*,:()[]".contains(c));
        if !(name == "*" || name.is_empty() && !classes.is_empty() || is_name(name))
            || !classes.iter().all(|c| is_name(c))
        {
            return None;
        }
        let name = Some(name).filter(|n| !matches!(*n, "" | "*")).map(Into::into);
        *spec += if name.is_some() { TAG } else { 0 } + CLASS * classes.len() as u32;
        Some(ViewPart { tag, name, classes, alone: false })
    }

    fn pseudo_element(&mut self) -> Option<Pseudo> {
        match self.name()?.to_ascii_lowercase().as_str() {
            "before" => Some(Pseudo::Before),
            "after" => Some(Pseudo::After),
            "details-content" => Some(Pseudo::DetailsContent),
            "target-text" => Some(Pseudo::highlight(TARGET_TEXT)),
            "highlight" => Some(self.argument().map_or(Pseudo::Other, Pseudo::highlight)),
            "cue" => {
                self.argument();
                Some(Pseudo::Other)
            }
            "marker" => Some(Pseudo::Marker),
            "backdrop" => Some(Pseudo::Backdrop),
            "selection" | "-moz-selection" => Some(Pseudo::Selection),
            "first-letter" => Some(Pseudo::FirstLetter),
            "first-line" => Some(Pseudo::FirstLine),
            "grammar-error" | "spelling-error" => Some(Pseudo::Other),
            "placeholder" | "-webkit-input-placeholder" => Some(Pseudo::Placeholder),
            "-webkit-slider-runnable-track" => Some(Pseudo::Track),
            "-webkit-slider-thumb" => Some(Pseudo::Thumb),
            "-webkit-progress-bar" | "-webkit-meter-bar" => Some(Pseudo::Bar),
            "-webkit-progress-value" | "-webkit-meter-optimum-value" => Some(Pseudo::Filled),
            "file-selector-button" | "-webkit-file-upload-button" => Some(Pseudo::Button),
            "-webkit-color-swatch" => Some(Pseudo::Swatch),
            "-webkit-calendar-picker-indicator" | "picker-icon" => Some(Pseudo::Opener),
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
                            let rest = self.src[self.pos..].chars().take(6);
                            let hex: String = rest.take_while(char::is_ascii_hexdigit).collect();
                            if hex.is_empty() {
                                let c = self.peek()?;
                                self.pos += c.len_utf8();
                                if c != '\n' {
                                    s.push(c);
                                }
                            } else {
                                self.pos += hex.len();
                                if self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                                    self.pos += 1;
                                }
                                s.push(from_hex(&hex));
                            }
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
        if let Some(text) = in_other_words(&name) {
            let s = Parser { src: text, pos: 0, depth: self.depth + 1, reach: Reach::Own }.selector()?;
            out.push(Simple::Is(vec![s]));
            *spec += CLASS;
            return Some(());
        }
        let simple = match name.as_str() {
            "before" | "after" | "first-line" | "first-letter" => {
                *pseudo = Some(match name.as_str() {
                    "before" => Pseudo::Before,
                    "after" => Pseudo::After,
                    "first-letter" => Pseudo::FirstLetter,
                    _ => Pseudo::FirstLine,
                });
                *spec += TAG;
                return Some(());
            }
            "hover" => Simple::Hover,
            "active" => Simple::Active,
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
            "visited" | "autofill" | "-webkit-autofill" | "volume-locked" => Simple::Never,
            "-fs-wrong" => Simple::Filled(Filled::Wrong),
            "-fs-in-range" => Simple::Filled(Filled::InRange),
            "-fs-out-of-range" => Simple::Filled(Filled::OutOfRange),
            "-fs-submits" => Simple::Filled(Filled::Submits),
            "fullscreen" | "-webkit-full-screen" | "modal" | "popover-open" | "picture-in-picture" => {
                let name = match name.as_str() {
                    "modal" => "data-fastshark-modal",
                    "popover-open" => "data-fastshark-popover",
                    "picture-in-picture" => "data-fastshark-small",
                    _ => "data-fastshark-fullscreen",
                };
                Simple::Attr { name: name.into(), op: AttrOp::Exists, value: "".into(), ignore_case: false }
            }
            "active-view-transition" => {
                let name = "data-fastshark-view".into();
                Simple::Attr { name, op: AttrOp::Exists, value: "".into(), ignore_case: false }
            }
            "active-view-transition-type" => {
                let is_name =
                    |t: &str| !t.is_empty() && !t.contains(|c: char| c.is_whitespace() || "\"'\\,()".contains(c));
                let all: Vec<&str> = self.argument()?.split(',').map(str::trim).collect();
                if !all.iter().all(|t| is_name(t)) {
                    return None;
                }
                let all: Vec<String> = all.iter().map(|t| format!("[data-fastshark-view~=\"{t}\"]")).collect();
                Simple::Is(list(&all.join(","), self.depth + 1, false)?)
            }
            "state" => {
                let value = self.argument()?.trim().into();
                let name = "data-fastshark-states".into();
                Simple::Attr { name, op: AttrOp::Word, value, ignore_case: false }
            }
            "required" => {
                Simple::Attr { name: "required".into(), op: AttrOp::Exists, value: "".into(), ignore_case: false }
            }
            "open" => Simple::Attr { name: "open".into(), op: AttrOp::Exists, value: "".into(), ignore_case: false },
            "placeholder-shown" => Simple::PlaceholderShown,
            "read-only" | "read-write" => Simple::ReadOnly(name == "read-only"),
            "defined" => Simple::Not(Vec::new()),
            "lang" => {
                let all = self.argument()?;
                let one = |l: &str| l.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
                let all: Vec<String> = all.split(',').map(one).collect();
                if all.iter().any(|l| l.is_empty() || l.contains(char::is_whitespace)) {
                    return None;
                }
                Simple::Lang(all)
            }
            "dir" => match self.argument()?.trim().to_ascii_lowercase().as_str() {
                "rtl" => Simple::Dir(true),
                "ltr" => Simple::Dir(false),
                _ => Simple::Never,
            },
            _ => return None,
        };
        out.push(simple);
        *spec += CLASS;
        Some(())
    }
}

/// The name under which the text is marked that an address points to.
pub const TARGET_TEXT: &str = "-fastshark-target";

/// Classes that follow from others.
fn in_other_words(name: &str) -> Option<&'static str> {
    Some(match name {
        "target" => "[data-fastshark-target]",
        "invalid" => ":is(:-fs-wrong, :is(form, fieldset):has(:-fs-wrong))",
        "valid" => {
            ":is(input, select, textarea, button, output, object, form, fieldset):not(:disabled, :-fs-wrong, :is(form, fieldset):has(:-fs-wrong))"
        }
        "user-invalid" => "[data-fastshark-touched]:-fs-wrong",
        "user-valid" => "[data-fastshark-touched]:not(:-fs-wrong)",
        "optional" => ":is(input, select, textarea, button):not([required])",
        "in-range" => ":-fs-in-range",
        "out-of-range" => ":-fs-out-of-range",
        "indeterminate" => ":is([data-fastshark-undecided], progress:not([value]))",
        "default" => ":is(input[checked], option[selected], :-fs-submits)",
        "playing" => ":is(audio, video)[data-fastshark-media~=playing]",
        "paused" => ":is(audio, video):not([data-fastshark-media~=playing])",
        "muted" => ":is(audio, video)[data-fastshark-media~=muted]",
        "seeking" => ":is(audio, video)[data-fastshark-media~=seeking]",
        "buffering" => ":is(audio, video)[data-fastshark-media~=buffering]",
        "stalled" => ":is(audio, video)[data-fastshark-media~=stalled]",
        _ => return None,
    })
}

/// The character of an escape. Those that do not exist have a sign of their own.
fn from_hex(hex: &str) -> char {
    u32::from_str_radix(hex, 16).ok().filter(|c| *c != 0).and_then(char::from_u32).unwrap_or('\u{FFFD}')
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
    /// The rarest name of the rightmost compound; rules are looked up by it.
    pub fn key(&self) -> Option<u64> {
        let all = self.parts[0].1.iter().filter_map(Simple::feature).filter(|f| f.0 < ATTRIBUTE);
        all.min_by_key(|f| f.0).map(|f| f.1)
    }

    /// Whether hovering or focusing `node` could change what this matches.
    pub fn reacts_to(&self, doc: &Document, node: NodeId) -> bool {
        self.parts.iter().any(|(_, simple)| {
            let state = State::default();
            simple.iter().any(Simple::is_dynamic)
                && simple.iter().filter(|s| !s.is_dynamic()).all(|s| s.matches(doc, node, &state))
        })
    }

    /// Notes what this looks at.
    pub fn traits(&self, t: &mut Traits) {
        let reach = match &self.reach {
            Reach::Own | Reach::Host => SELF,
            // These mean something else than the element they look at.
            Reach::Slotted(_) | Reach::Part(_) | Reach::View(_) => SELF | BELOW,
        };
        let name = |s: &Simple| match s {
            Simple::Id(c) => Some((0, feature(b'#', c))),
            Simple::Class(c) => Some((1, feature(b'.', c))),
            Simple::Tag(c) => Some((2, feature(b't', c))),
            Simple::Attr { name, .. } => Some((3, feature(b'[', name))),
            _ => None,
        };
        let is_own = matches!(self.reach, Reach::Own);
        let all = self.parts[0].1.iter().filter(|_| is_own).filter_map(name);
        t.subject = all.min().map_or(ANYONE, |n| n.1);
        self.note_all(t, reach, &mut None);
        if let Reach::Slotted(l) = &self.reach {
            l.iter().for_each(|s| s.note_all(t, SELF, &mut None));
        }
    }

    /// Every part has a name of its own, and nothing depends on neighbours.
    fn is_plain(&self) -> bool {
        let named = |s: &Simple| matches!(s, Simple::Tag(_) | Simple::Class(_) | Simple::Id(_) | Simple::Attr { .. });
        self.parts.iter().all(|(c, all)| !is_beside_of(c) && !all.is_empty() && all.iter().all(named))
    }

    fn compound(all: Vec<Simple>) -> Selector {
        let parts = vec![(Combinator::Descendant, all)];
        Selector { parts, specificity: 0, pseudo: None, reach: Reach::Own, needs: Needs::default() }
    }

    /// `reach` is that of the rightmost part. Inside of a `:has()` everything
    /// goes to its list.
    fn note_all(&self, t: &mut Traits, reach: u8, inside: &mut Option<HashSet<u64>>) {
        for (i, (_, simple)) in self.parts.iter().enumerate() {
            let is_beside = is_beside_of;
            // From this part to the right.
            let way = self.parts[1..=i].iter().rev().map(|(c, _)| c);
            let mut here = 0;
            let mut way = way.peekable();
            if way.peek().is_none() {
                here = reach;
            } else if !way.peek().is_some_and(|c| is_beside(c)) {
                here = BELOW;
            } else {
                here |= if way.all(is_beside) && reach & !(SELF | BESIDE) == 0 { BESIDE } else { BESIDE_BELOW };
            }
            // The one to the right of a neighbour, or with a place.
            let after = self.parts.get(i + 1).is_some_and(|(c, _)| is_beside(c));
            let has_place = simple.iter().any(|s| matches!(s, Simple::Nth { .. }));
            if (after || has_place) && inside.is_none() {
                let kept = here;
                match self.parts[i].1.iter().find_map(|s| match s {
                    Simple::Class(c) => Some(feature(b'.', c)),
                    _ => None,
                }) {
                    Some(f) => t.note_placed(f, kept),
                    None => match self.parts[i].1.iter().find_map(|s| match s {
                        Simple::Tag(c) => Some(feature(b't', c)),
                        _ => None,
                    }) {
                        Some(f) => t.note_placed(f, kept),
                        None => {
                            t.any_placed |= kept;
                            t.note_below(Cause::Placed(ANYONE), kept);
                        }
                    },
                }
            }
            for s in simple {
                s.note(t, here, inside);
            }
            if inside.is_none() && simple.iter().any(Simple::is_dynamic) {
                let mut rest = simple.clone();
                rest.retain(|s| matches!(s, Simple::Tag(_) | Simple::Id(_) | Simple::Class(_)));
                let (like, features) = (Selector::compound(rest), HashSet::default());
                let is_host = t.in_host || simple.iter().any(|s| matches!(s, Simple::Host(_)));
                let subject = t.subject;
                t.states.push(Anchor {
                    like,
                    reach: here,
                    is_beside: false,
                    is_host,
                    features,
                    is_strict: false,
                    subject,
                });
            }
            if simple.iter().any(|s| matches!(s, Simple::Has(_))) {
                let mut rest = simple.clone();
                rest.retain(|s| !matches!(s, Simple::Has(_)));
                let like = Selector::compound(rest);
                for s in simple {
                    let Simple::Has(l) = s else { continue };
                    let mut features = Some(HashSet::default());
                    l.iter().for_each(|(_, s)| s.note_all(t, 0, &mut features));
                    let features = features.unwrap_or_default();
                    let is_beside = l.iter().any(|(c, _)| is_beside(c));
                    if let Some(all) = inside {
                        // One in the other.
                        all.extend(&features);
                    }
                    let is_strict = l.iter().all(|(c, s)| !is_beside_of(c) && s.is_plain());
                    let (is_host, subject) = (t.in_host, t.subject);
                    t.anchors.push(Anchor {
                        like: like.clone(),
                        reach: here,
                        is_beside,
                        is_host,
                        features,
                        is_strict,
                        subject,
                    });
                }
            }
        }
    }

    /// Whether an element could match but for its state.
    fn may_be(&self, doc: &Document, id: NodeId, state: &State) -> bool {
        self.parts[0].1.iter().all(|s| match s {
            Simple::Tag(_) | Simple::Id(_) | Simple::Class(_) => s.matches(doc, id, state),
            _ => true,
        })
    }

    pub fn is_dynamic(&self) -> bool {
        self.parts.iter().any(|(_, s)| s.iter().any(Simple::is_dynamic))
    }

    /// Something that every element has which matches, and whether that is all
    /// it needs.
    pub fn mark(&self) -> Option<(Mark<'_>, bool)> {
        let all = &self.parts[0].1;
        let of = |s: &'_ Simple| match s {
            Simple::Id(_) => 0,
            Simple::Class(_) => 1,
            Simple::Tag(_) => 2,
            _ => 3,
        };
        let mark = match all.iter().min_by_key(|s| of(s))? {
            Simple::Id(i) => Mark::Id(i),
            Simple::Class(c) => Mark::Class(c),
            Simple::Tag(t) => Mark::Tag(t),
            _ => return None,
        };
        Some((mark, all.len() == 1 && self.parts.len() == 1 && self.pseudo.is_none()))
    }

    /// Whether only the document decides what matches, and nothing that the
    /// user does.
    pub fn is_lasting(&self) -> bool {
        let lasting = |l: &[Selector]| l.iter().all(Selector::is_lasting);
        self.parts.iter().flat_map(|p| &p.1).all(|s| match s {
            Simple::Tag(_) | Simple::Id(_) | Simple::Class(_) | Simple::Nth { .. } | Simple::Root | Simple::Empty => {
                true
            }
            Simple::Not(l) | Simple::Is(l) => lasting(l),
            _ => false,
        })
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
    let Some(inner) = inner else { return false };
    // Parts of a shadow tree are also around what lies in its slots.
    doc.upwards(inner).any(|n| n == node)
        || doc.has_shadows() && doc.host(doc.top(node)).is_some() && crate::flat::outward(doc, inner).any(|n| n == node)
}

pub fn has_class(classes: &str, class: &str) -> bool {
    classes.split_ascii_whitespace().any(|c| c == class)
}

const ATTRIBUTE: u8 = 3;

impl Simple {
    /// The name that it asks for, after how rare such names are.
    fn feature(&self) -> Option<(u8, u64)> {
        match self {
            Simple::Id(i) => Some((0, feature(b'#', i))),
            Simple::Class(c) => Some((1, feature(b'.', c))),
            Simple::Tag(t) => Some((2, feature(b't', t))),
            Simple::Attr { name, .. } => Some((ATTRIBUTE, feature(b'[', name))),
            _ => None,
        }
    }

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

    /// Notes what this looks at, in a part with this reach.
    fn note(&self, t: &mut Traits, reach: u8, inside: &mut Option<HashSet<u64>>) {
        match self {
            Simple::Tag(c) if inside.is_some() => t.note(b't', c, reach, inside),
            Simple::Class(c) => t.note(b'.', c, reach, inside),
            Simple::Id(c) => t.note(b'#', c, reach, inside),
            Simple::Attr { name, .. } => t.note(b'[', name, reach, inside),
            Simple::Empty => t.note(b':', "empty", reach, inside),
            Simple::Link => t.note(b'[', "href", reach, inside),
            Simple::Lang(_) => ["lang", "xml:lang"].iter().for_each(|n| t.note(b'[', n, reach | BELOW, inside)),
            Simple::Dir(_) => t.note(b'[', "dir", reach | BELOW, inside),
            Simple::PlaceholderShown => {
                ["value", "placeholder"].iter().for_each(|n| t.note(b'[', n, reach, inside));
                t.note(b':', "state", reach, inside);
            }
            Simple::ReadOnly(_) => {
                ["readonly", "disabled", "contenteditable", "type"].iter().for_each(|n| t.note(b'[', n, reach, inside));
            }
            Simple::Filled(_) => crate::state::ABOUT_VALUES.iter().for_each(|n| t.note(b'[', n, reach, inside)),
            Simple::Checked => ["checked", "selected"].iter().for_each(|n| t.note(b'[', n, reach, inside)),
            Simple::Disabled(_) => t.note(b'[', "disabled", reach, inside),
            // Those that are not in a `:has()` are in `states`.
            Simple::Hover | Simple::Active | Simple::Focus | Simple::FocusVisible | Simple::FocusWithin
                if inside.is_some() =>
            {
                t.note(b':', "state", reach, inside);
            }
            Simple::Not(l) | Simple::Is(l) => l.iter().for_each(|s| s.note_all(t, reach, inside)),
            Simple::Host(l) | Simple::HostContext(l) => {
                let was = std::mem::replace(&mut t.in_host, matches!(self, Simple::Host(_)));
                // The host itself is what changes; what is above it is not.
                let more = if matches!(self, Simple::Host(_)) { 0 } else { BELOW };
                l.iter().for_each(|s| s.note_all(t, reach | more, inside));
                t.in_host = was;
            }
            // Of `Has` the caller takes care.
            _ => {}
        }
    }

    fn is_dynamic(&self) -> bool {
        match self {
            Simple::Hover | Simple::Active | Simple::Focus | Simple::FocusVisible | Simple::FocusWithin => true,
            Simple::Not(l) | Simple::Is(l) | Simple::Host(l) | Simple::HostContext(l) => {
                l.iter().any(Selector::is_dynamic)
            }
            Simple::Has(l) => l.iter().any(|(_, s)| s.is_dynamic()),
            _ => false,
        }
    }

    fn matches(&self, doc: &Document, node: NodeId, state: &State) -> bool {
        match self {
            Simple::Tag(t) => {
                doc.tag(node) == Some(t)
                    || matches!(doc.odd(node), Some(Odd::Element { local, .. }) if local.eq_ignore_ascii_case(t))
            }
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
            Simple::Lang(all) => {
                let own = |n: NodeId| doc.attr(n, "xml:lang").or_else(|| doc.attr(n, "lang"));
                let Some(l) = doc.upwards(node).find_map(own).filter(|l| !l.is_empty()) else { return false };
                let l = l.to_ascii_lowercase();
                all.iter().any(|w| w == "*" || AttrOp::Dash.test(&l, w.strip_prefix("*-").unwrap_or(w)))
            }
            Simple::Dir(rtl) => {
                let own = |n: NodeId| match doc.attr(n, "dir")?.to_ascii_lowercase().as_str() {
                    "rtl" => Some(true),
                    "ltr" => Some(false),
                    "auto" => {
                        let text = doc.descendants(n).filter_map(|n| doc.text(n)).flat_map(str::chars);
                        Some(crate::bidi::starts_rtl(text))
                    }
                    _ => None,
                };
                doc.upwards(node).find_map(own).unwrap_or(false) == *rtl
            }
            Simple::PlaceholderShown => {
                matches!(doc.tag(node), Some("input" | "textarea"))
                    && doc.attr(node, "placeholder").is_some()
                    && state.value(doc, node).is_empty()
            }
            Simple::ReadOnly(yes) => {
                let has = |n: &str| state.attr(doc, node, n).is_some();
                let writes = match doc.tag(node) {
                    Some("textarea") => !has("readonly") && !has("disabled"),
                    Some("input") => {
                        const NOT: &[&str] = &[
                            "button", "submit", "reset", "checkbox", "radio", "file", "hidden", "image", "range",
                            "color",
                        ];
                        let kind = doc.attr(node, "type").unwrap_or("text").to_ascii_lowercase();
                        !has("readonly") && !has("disabled") && !NOT.contains(&&*kind)
                    }
                    _ => {
                        let own = |n: NodeId| doc.attr(n, "contenteditable").map(|v| !v.eq_ignore_ascii_case("false"));
                        doc.upwards(node).find_map(own).unwrap_or(false)
                    }
                };
                writes != *yes
            }
            Simple::Root => doc.parent(node) == Some(Document::ROOT),
            Simple::Scope => match state.scope {
                Some(s) => s == node,
                None => doc.parent(node) == Some(Document::ROOT),
            },
            Simple::Empty => doc.children(node).all(|c| doc.comment(c).is_some() || doc.text(c) == Some("")),
            Simple::Link => matches!(doc.tag(node), Some("a" | "area")) && doc.attr(node, "href").is_some(),
            Simple::Filled(how) => how.is(doc, node, state),
            Simple::Checked => {
                state.attr(doc, node, "checked").is_some() || state.attr(doc, node, "selected").is_some()
            }
            Simple::Disabled(want) => {
                let control =
                    matches!(doc.tag(node), Some("button" | "input" | "select" | "textarea" | "option" | "fieldset"));
                control && doc.attr(node, "disabled").is_some() == *want
            }
            Simple::Hover => contains(doc, node, state.hover),
            Simple::Active => contains(doc, node, state.active),
            // That of a page in a frame is there, and not around it.
            Simple::Focus => state.focus == Some(node) && !doc.is_frame(node),
            Simple::FocusVisible => {
                let is_text = || matches!(crate::state::control(doc, node), Some(crate::state::Control::Text { .. }));
                state.focus == Some(node) && (!state.by_mouse || is_text()) && !doc.is_frame(node)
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
