use crate::heap::{Flags, NO_SHAPE};
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Flat, HashMap, Key, Obj, Str, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let j = vm.plain_object();
    vm.tag(j, "JSON");
    vm.methods(
        j,
        &[("isRawJSON", 1, is_raw_json), ("parse", 2, parse), ("rawJSON", 1, raw_json), ("stringify", 3, stringify)],
    );
    vm.set_global_value("JSON", Value::Obj(j));
}

/// A character in either kind of string.
trait Unit: Copy + PartialEq + Into<u16> {
    fn make(all: &[Self]) -> Str;
}

impl Unit for u8 {
    fn make(all: &[u8]) -> Str {
        Str::latin(all)
    }
}

impl Unit for u16 {
    fn make(all: &[u16]) -> Str {
        Str::from_units(all)
    }
}

/// The collector never runs while this reads.
struct Parser<'a, U> {
    s: &'a [U],
    at: usize,
    depth: u32,
    /// Names that came before: where in the text, and what they are. Lists of
    /// similar objects have the same few again and again.
    names: [(u32, u32, Key); NAMES],
    /// The shape that comes from another one with one more name.
    shapes: [(u32, Key, u32); NAMES],
}

const NAMES: usize = 64;

const MAX_DEPTH: u32 = 5000;

impl Vm {
    pub fn parse_json(&mut self, s: &Str) -> Res {
        let v = match s.flat() {
            Flat::Latin(b) => Parser::new(b).all(self),
            Flat::Wide(b) => Parser::new(b).all(self),
        }?;
        Ok(self.keep(v))
    }

    pub fn to_json(&mut self, v: &Value) -> Res<Option<String>> {
        let mut w = Writer {
            out: Out::default(),
            indent: Vec::new(),
            level: 0,
            replacer: Value::Undefined,
            only: None,
            stack: Vec::new(),
        };
        let holder = self.plain_object();
        let empty = self.heap.key("");
        self.heap.put(holder, empty, v.clone(), Flags::ALL);
        Ok(w.write(self, holder, empty, v.clone())?.then(|| w.out.finish().to_text()))
    }
}

impl<'a, U: Unit> Parser<'a, U> {
    fn new(s: &'a [U]) -> Self {
        Parser { s, at: 0, depth: 0, names: [(0, 0, k::LENGTH); NAMES], shapes: [(NO_SHAPE, k::LENGTH, 0); NAMES] }
    }

    fn all(&mut self, vm: &mut Vm) -> Res {
        self.space();
        let v = self.value(vm)?;
        self.space();
        if self.at < self.s.len() { Err(self.fail(vm)) } else { Ok(v) }
    }

    #[inline]
    fn unit(&self, i: usize) -> u16 {
        self.s.get(i).map_or(0, |u| (*u).into())
    }

    #[inline]
    fn peek(&self) -> u16 {
        self.unit(self.at)
    }

    fn units(&self, from: usize, to: usize) -> Vec<u16> {
        self.s[from..to].iter().map(|u| (*u).into()).collect()
    }

    fn space(&mut self) {
        while matches!(self.peek(), 9 | 10 | 13 | 32) && self.at < self.s.len() {
            self.at += 1;
        }
    }

    fn fail(&self, vm: &mut Vm) -> Value {
        if self.at >= self.s.len() {
            return vm.syntax_error("Unexpected end of JSON input");
        }
        let c = String::from_utf16_lossy(&self.units(self.at, self.at + 1));
        vm.syntax_error(&format!("Unexpected token '{c}' in JSON at position {}", self.at))
    }

    fn word(&mut self, vm: &mut Vm, w: &str, v: Value) -> Res {
        if self.s[self.at..].iter().take(w.len()).map(|u| (*u).into()).eq(w.encode_utf16()) {
            self.at += w.len();
            return Ok(v);
        }
        Err(self.fail(vm))
    }

    fn value(&mut self, vm: &mut Vm) -> Res {
        match char::from_u32(u32::from(self.peek())).unwrap_or(' ') {
            '"' => self.string(vm).map(Value::Str),
            '{' | '[' => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(vm.range_error("Maximum call stack size exceeded"));
                }
                let r = if self.peek() == 91 { self.array(vm) } else { self.object(vm) };
                self.depth -= 1;
                r
            }
            't' => self.word(vm, "true", Value::Bool(true)),
            'f' => self.word(vm, "false", Value::Bool(false)),
            'n' => self.word(vm, "null", Value::Null),
            '-' | '0'..='9' => self.number(vm),
            _ => Err(self.fail(vm)),
        }
    }

    fn number(&mut self, vm: &mut Vm) -> Res {
        let start = self.at;
        let digits = |p: &mut Self| {
            let from = p.at;
            while (48..58).contains(&p.peek()) {
                p.at += 1;
            }
            p.at > from
        };
        if self.peek() == 45 {
            self.at += 1;
        }
        if self.peek() == 48 {
            self.at += 1;
        } else if !digits(self) {
            return Err(self.fail(vm));
        }
        if self.peek() == 46 {
            self.at += 1;
            if !digits(self) {
                return Err(self.fail(vm));
            }
        }
        if matches!(self.peek(), 69 | 101) {
            self.at += 1;
            if matches!(self.peek(), 43 | 45) {
                self.at += 1;
            }
            if !digits(self) {
                return Err(self.fail(vm));
            }
        }
        let short = self.at - start < 16;
        let digits = self.s[start..self.at].iter().map(|u| (*u).into());
        if short && digits.clone().all(|u: u16| (48..58).contains(&u)) {
            return Ok(Value::Num(digits.fold(0u64, |n, u| n * 10 + u64::from(u - 48)) as f64));
        }
        let text: String = digits.map(|u| u as u8 as char).collect();
        Ok(Value::Num(text.parse().unwrap_or(f64::NAN)))
    }

    fn string(&mut self, vm: &mut Vm) -> Res<Str> {
        self.at += 1;
        let start = self.at;
        while self.at < self.s.len() && !matches!(self.peek(), 34 | 92 | 0..32) {
            self.at += 1;
        }
        if self.peek() == 34 {
            self.at += 1;
            return Ok(U::make(&self.s[start..self.at - 1]));
        }
        let mut out = self.units(start, self.at);
        loop {
            if self.at >= self.s.len() {
                return Err(self.fail(vm));
            }
            let u = self.peek();
            self.at += 1;
            match u {
                34 => return Ok(Str::from_units(&out)),
                0..32 => {
                    self.at -= 1;
                    return Err(self.fail(vm));
                }
                92 => {
                    let e = self.peek();
                    self.at += 1;
                    out.push(match e {
                        34 | 47 | 92 => e,
                        98 => 8,
                        102 => 12,
                        110 => 10,
                        114 => 13,
                        116 => 9,
                        117 => {
                            let end = (self.at + 4).min(self.s.len());
                            let hex = String::from_utf16(&self.units(self.at.min(end), end)).ok();
                            let hex = hex.filter(|h| h.len() == 4);
                            let hex = hex.filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
                            let Some(v) = hex.and_then(|h| u16::from_str_radix(&h, 16).ok()) else {
                                return Err(self.fail(vm));
                            };
                            self.at += 4;
                            v
                        }
                        _ => {
                            self.at -= 1;
                            return Err(self.fail(vm));
                        }
                    });
                }
                u => out.push(u),
            }
        }
    }

    fn array(&mut self, vm: &mut Vm) -> Res {
        self.at += 1;
        self.space();
        let mut items = Vec::new();
        if self.peek() == 93 {
            self.at += 1;
            return Ok(Value::Obj(vm.make(Proto::Array, Kind::Array(items))));
        }
        loop {
            self.space();
            items.push(self.value(vm)?);
            self.space();
            self.at += 1;
            match self.unit(self.at - 1) {
                44 => {}
                93 => {
                    vm.heap.debt += items.len() * size_of::<Value>();
                    return Ok(Value::Obj(vm.make(Proto::Array, Kind::Array(items))));
                }
                _ => {
                    self.at -= 1;
                    return Err(self.fail(vm));
                }
            }
        }
    }

    /// The name of a property, with quotes.
    fn name(&mut self, vm: &mut Vm) -> Res<Key> {
        let start = self.at + 1;
        let (mut end, mut hash) = (start, 0usize);
        while end < self.s.len() && !matches!(self.unit(end), 34 | 92 | 0..32) {
            hash = hash.wrapping_mul(31).wrapping_add(self.unit(end).into());
            end += 1;
        }
        if self.unit(end) != 34 {
            let name = self.string(vm)?;
            return Ok(vm.heap.atoms.key(&name));
        }
        let place = (hash ^ hash >> 6) % NAMES;
        let (from, len, key) = self.names[place];
        self.at = end + 1;
        let now = &self.s[start..end];
        if len > 0 && self.s[from as usize..(from + len) as usize] == *now {
            return Ok(key);
        }
        let key = vm.heap.atoms.key(&U::make(now));
        if end < u32::MAX as usize {
            self.names[place] = (start as u32, (end - start) as u32, key);
        }
        Ok(key)
    }

    fn put(&mut self, vm: &mut Vm, o: Obj, key: Key, v: Value) {
        let shape = vm.heap.get(o).shape;
        let place = (shape as usize).wrapping_mul(7).wrapping_add(key.number() as usize) % NAMES;
        let (from, name, to) = self.shapes[place];
        if from == shape && name == key && shape != NO_SHAPE && vm.heap.add_cached(o, to, v.clone()) {
            return;
        }
        let count = vm.heap.get(o).slots.len();
        vm.heap.put(o, key, v, Flags::ALL);
        let after = vm.heap.get(o);
        if after.shape != shape && after.shape != NO_SHAPE && after.slots.len() == count + 1 {
            self.shapes[place] = (shape, key, after.shape);
        }
    }

    fn object(&mut self, vm: &mut Vm) -> Res {
        self.at += 1;
        let o = vm.make(Proto::Object, Kind::Ordinary);
        self.space();
        if self.peek() == 125 {
            self.at += 1;
            return Ok(Value::Obj(o));
        }
        loop {
            self.space();
            if self.peek() != 34 {
                return Err(self.fail(vm));
            }
            let key = self.name(vm)?;
            self.space();
            if self.peek() != 58 {
                return Err(self.fail(vm));
            }
            self.at += 1;
            self.space();
            let v = self.value(vm)?;
            self.put(vm, o, key, v);
            self.space();
            self.at += 1;
            match self.unit(self.at - 1) {
                44 => {}
                125 => return Ok(Value::Obj(o)),
                _ => {
                    self.at -= 1;
                    return Err(self.fail(vm));
                }
            }
        }
    }
}

fn parse(vm: &mut Vm, c: Call) -> Res {
    let (s, f) = (vm.arg(c, 0), vm.arg(c, 1));
    let s = vm.to_str(&s)?;
    let v = vm.parse_json(&s)?;
    if !vm.is_callable(&f) {
        return Ok(v);
    }
    let units = s.to_units();
    let node = read_node(vm, &units, &mut 0)?;
    let holder = vm.plain_object();
    let empty = vm.heap.key("");
    vm.heap.put(holder, empty, v, Flags::ALL);
    revive(vm, holder, empty, &f, Some(&node), 0)
}

/// What the text said, for the third argument of the function that changes
/// the values.
enum Node {
    /// A number, a string and the like, with how it was written.
    Plain(Value, Str),
    List(Vec<Node>),
    Object(HashMap<Key, Node>),
}

/// The text is known to be right.
fn read_node(vm: &mut Vm, s: &[u16], at: &mut usize) -> Res<Node> {
    let skip = |at: &mut usize| {
        while matches!(s.get(*at), Some(9 | 10 | 13 | 32)) {
            *at += 1;
        }
    };
    let string = |at: &mut usize| {
        let from = *at;
        *at += 1;
        while s.get(*at).is_some_and(|u| *u != 34) {
            *at += if s[*at] == 92 { 2 } else { 1 };
        }
        *at += 1;
        Str::from_units(&s[from..(*at).min(s.len())])
    };
    skip(at);
    let node = match s.get(*at) {
        Some(91) => {
            *at += 1;
            let mut all = Vec::new();
            skip(at);
            while s.get(*at).is_some_and(|u| *u != 93) {
                all.push(read_node(vm, s, at)?);
                *at += usize::from(s.get(*at) == Some(&44));
                skip(at);
            }
            *at += 1;
            Node::List(all)
        }
        Some(123) => {
            *at += 1;
            let mut all = HashMap::default();
            skip(at);
            while s.get(*at).is_some_and(|u| *u != 125) {
                let name = string(at);
                let name = vm.parse_json(&name)?;
                let key = vm.to_key(&name)?;
                skip(at);
                *at += 1;
                all.insert(key, read_node(vm, s, at)?);
                *at += usize::from(s.get(*at) == Some(&44));
                skip(at);
            }
            *at += 1;
            Node::Object(all)
        }
        Some(34) => {
            let text = string(at);
            Node::Plain(vm.parse_json(&text)?, text)
        }
        _ => {
            let from = *at;
            while s.get(*at).is_some_and(|u| !matches!(u, 9 | 10 | 13 | 32 | 44 | 93 | 125)) {
                *at += 1;
            }
            let text = Str::from_units(&s[from..*at]);
            Node::Plain(vm.parse_json(&text)?, text)
        }
    };
    skip(at);
    Ok(node)
}

fn revive(vm: &mut Vm, holder: Obj, key: Key, f: &Value, node: Option<&Node>, depth: u32) -> Res {
    if depth > 1000 {
        return Err(vm.range_error("Maximum call stack size exceeded"));
    }
    let v = vm.get(holder, key)?;
    let context = vm.plain_object();
    if let Some(Node::Plain(was, text)) = node
        && was.same_value(&v)
    {
        vm.heap.put(context, k::SOURCE, Value::Str(text.clone()), Flags::ALL);
    }
    if let Value::Obj(o) = v {
        if super::array::is_list(vm, &v)? {
            let n = vm.length(o)?;
            for i in 0..n {
                let inner = if let Some(Node::List(all)) = node { all.get(i) } else { None };
                let key = vm.index_key(i);
                revive_member(vm, o, key, f, inner, depth)?;
            }
        } else {
            for key in vm.enumerable_names(o)? {
                let inner = if let Some(Node::Object(all)) = node { all.get(&key) } else { None };
                revive_member(vm, o, key, f, inner, depth)?;
            }
        }
    }
    let name = vm.key_value(key);
    vm.call(f, Value::Obj(holder), &[name, v, Value::Obj(context)])
}

fn revive_member(vm: &mut Vm, o: Obj, key: Key, f: &Value, node: Option<&Node>, depth: u32) -> Res<()> {
    let new = revive(vm, o, key, f, node, depth + 1)?;
    if new.is_undefined() {
        vm.delete(o, key)?;
    } else {
        vm.define(o, key, &crate::props::Descriptor::data(new, Flags::ALL))?;
    }
    Ok(())
}

fn is_raw(vm: &Vm, o: Obj) -> bool {
    matches!(vm.heap.kind(o), Kind::Slots(Tag::RawJson, _))
}

fn is_raw_json(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    Ok(Value::Bool(v.as_obj().is_some_and(|o| is_raw(vm, o))))
}

/// Text that `stringify` copies as it is.
fn raw_json(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let s = vm.to_str(&v)?;
    let is_space = |u: u16| matches!(u, 9 | 10 | 13 | 32);
    let ends = [0, s.len().saturating_sub(1)].map(|i| s.unit(i));
    if s.is_empty() || ends.into_iter().any(is_space) || matches!(ends[0], 91 | 123) {
        return Err(vm.syntax_error("invalid text for JSON.rawJSON"));
    }
    vm.parse_json(&s)?;
    let o = vm.alloc(None, Kind::Slots(Tag::RawJson, vec![Value::Str(s.clone())]));
    let key = vm.heap.key("rawJSON");
    vm.heap.put(o, key, Value::Str(s), Flags::ALL);
    vm.heap.restrict(o, true);
    Ok(Value::Obj(o))
}

/// Text that has bytes until a character does not fit.
#[derive(Default)]
pub(super) struct Out {
    latin: Vec<u8>,
    wide: Option<Vec<u16>>,
}

impl Out {
    fn push(&mut self, c: u8) {
        match &mut self.wide {
            None => self.latin.push(c),
            Some(w) => w.push(c.into()),
        }
    }

    /// A part of another text.
    pub(super) fn part(&mut self, s: &Str, from: usize, to: usize) {
        match s.flat() {
            Flat::Latin(b) => self.latin(b.get(from..to).unwrap_or_default()),
            Flat::Wide(b) => b.get(from..to).unwrap_or_default().iter().for_each(|u| self.unit(*u)),
        }
    }

    fn latin(&mut self, s: &[u8]) {
        match &mut self.wide {
            None => self.latin.extend_from_slice(s),
            Some(w) => w.extend(s.iter().map(|c| u16::from(*c))),
        }
    }

    fn unit(&mut self, u: u16) {
        match (u8::try_from(u), &mut self.wide) {
            (_, Some(w)) => w.push(u),
            (Ok(c), None) => self.latin.push(c),
            (Err(_), None) => {
                let mut w: Vec<u16> = std::mem::take(&mut self.latin).into_iter().map(u16::from).collect();
                w.push(u);
                self.wide = Some(w);
            }
        }
    }

    pub(super) fn len(&self) -> usize {
        self.wide.as_ref().map_or(self.latin.len(), Vec::len)
    }

    fn truncate(&mut self, n: usize) {
        match &mut self.wide {
            None => self.latin.truncate(n),
            Some(w) => w.truncate(n),
        }
    }

    pub(super) fn finish(&mut self) -> Str {
        match self.wide.take() {
            None => Str::latin(std::mem::take(&mut self.latin)),
            Some(w) => Str::from_units(&w),
        }
    }
}

struct Writer {
    out: Out,
    indent: Vec<u16>,
    level: usize,
    replacer: Value,
    /// Names to include, if there is a list.
    only: Option<Vec<Key>>,
    stack: Vec<Obj>,
}

impl Writer {
    fn text(&mut self, s: &str) {
        self.out.latin(s.as_bytes());
    }

    fn quote(&mut self, s: &Str) {
        self.out.push(34);
        if let Flat::Latin(b) = s.flat() {
            let mut rest = &b[..];
            while let Some(i) = rest.iter().position(|c| matches!(c, 0..32 | 34 | 92)) {
                self.out.latin(&rest[..i]);
                match rest[i] {
                    34 => self.text("\\\""),
                    92 => self.text("\\\\"),
                    8 => self.text("\\b"),
                    9 => self.text("\\t"),
                    10 => self.text("\\n"),
                    12 => self.text("\\f"),
                    13 => self.text("\\r"),
                    c => self.text(&format!("\\u{c:04x}")),
                }
                rest = &rest[i + 1..];
            }
            self.out.latin(rest);
            self.out.push(34);
            return;
        }
        let units = s.to_units();
        for (i, u) in units.iter().enumerate() {
            match u {
                34 => self.text("\\\""),
                92 => self.text("\\\\"),
                8 => self.text("\\b"),
                9 => self.text("\\t"),
                10 => self.text("\\n"),
                12 => self.text("\\f"),
                13 => self.text("\\r"),
                0..32 => self.text(&format!("\\u{u:04x}")),
                0xD800..0xDC00 if units.get(i + 1).is_some_and(|n| (0xDC00..0xE000).contains(n)) => self.out.unit(*u),
                0xDC00..0xE000 if i > 0 && (0xD800..0xDC00).contains(&units[i - 1]) => self.out.unit(*u),
                0xD800..0xE000 => self.text(&format!("\\u{u:04x}")),
                u => self.out.unit(*u),
            }
        }
        self.out.push(34);
    }

    fn line(&mut self) {
        if !self.indent.is_empty() {
            self.out.push(10);
            for _ in 0..self.level {
                self.indent.iter().for_each(|u| self.out.unit(*u));
            }
        }
    }

    /// Returns false for what cannot be written, such as functions.
    fn write(&mut self, vm: &mut Vm, holder: Obj, key: Key, mut v: Value) -> Res<bool> {
        if matches!(v, Value::Obj(_) | Value::BigInt(_)) {
            let f = vm.get_v(&v, k::TO_JSON)?;
            if vm.is_callable(&f) {
                let name = vm.key_value(key);
                v = vm.call(&f, v, &[name])?;
            }
        }
        if !self.replacer.is_undefined() {
            let name = vm.key_value(key);
            let f = self.replacer.clone();
            v = vm.call(&f, Value::Obj(holder), &[name, v])?;
        }
        if let Value::Obj(o) = v
            && let Kind::Primitive(p) = vm.heap.kind(o)
        {
            v = match p.clone() {
                Value::Num(_) => Value::Num(vm.to_number(&v)?),
                Value::Str(_) => Value::Str(vm.to_str(&v)?),
                p => p,
            };
        }
        match v {
            Value::Null => self.text("null"),
            Value::Bool(b) => self.text(if b { "true" } else { "false" }),
            Value::Num(n) if n.is_finite() => {
                let mut digits = [0; 20];
                if n as i64 as f64 == n && n.abs() < 1e15 {
                    self.out.latin(crate::convert::whole_digits(n as i64, &mut digits));
                } else {
                    self.text(&crate::convert::number_to_string(n));
                }
            }
            Value::Num(_) => self.text("null"),
            Value::Str(s) => self.quote(&s),
            Value::BigInt(_) => return Err(vm.type_error("Do not know how to serialize a BigInt")),
            Value::Obj(o) if is_raw(vm, o) => {
                let Kind::Slots(_, s) = vm.heap.kind(o) else { return Ok(false) };
                if let Value::Str(s) = &s[0] {
                    s.units().for_each(|u| self.out.unit(u));
                }
            }
            Value::Obj(o) if !vm.heap.kind(o).is_callable() => self.object(vm, o)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn object(&mut self, vm: &mut Vm, o: Obj) -> Res<()> {
        if self.stack.contains(&o) {
            return Err(vm.type_error("Converting circular structure to JSON"));
        }
        if self.stack.len() > 1000 {
            return Err(vm.range_error("Maximum call stack size exceeded"));
        }
        if self.out.len() > crate::value::MAX_STRING {
            return Err(vm.range_error("Invalid string length"));
        }
        self.stack.push(o);
        self.level += 1;
        let is_array = super::array::is_list(vm, &Value::Obj(o))?;
        self.out.push(if is_array { 91 } else { 123 });
        let mut first = true;
        if is_array {
            for i in 0..vm.length(o)? {
                if !std::mem::take(&mut first) {
                    self.out.push(44);
                }
                self.line();
                let key = vm.index_key(i);
                let v = vm.get_index(o, i)?;
                if !self.write(vm, o, key, v)? {
                    self.text("null");
                }
            }
        } else {
            let mut is_plain = false;
            let keys = match &self.only {
                Some(k) => k.clone(),
                None => match vm.heap.plain_names(o) {
                    Some(k) => {
                        is_plain = true;
                        k
                    }
                    None => vm.enumerable_names(o)?,
                },
            };
            let shape = vm.heap.get(o).shape;
            for (i, key) in keys.into_iter().enumerate() {
                // Usually nothing happens in between.
                let object = vm.heap.get(o);
                let v = match object.slots.get(i) {
                    Some(v) if is_plain && object.shape == shape => v.clone(),
                    _ => vm.get(o, key)?,
                };
                let before = self.out.len();
                if !first {
                    self.out.push(44);
                }
                self.line();
                let name = vm.heap.atoms.text(key);
                self.quote(&name);
                self.out.push(58);
                if !self.indent.is_empty() {
                    self.out.push(32);
                }
                if self.write(vm, o, key, v)? {
                    first = false;
                } else {
                    self.out.truncate(before);
                }
            }
        }
        self.level -= 1;
        self.stack.pop();
        if !first {
            self.line();
        }
        self.out.push(if is_array { 93 } else { 125 });
        Ok(())
    }
}

fn stringify(vm: &mut Vm, c: Call) -> Res {
    let (v, replacer, space) = (vm.arg(c, 0), vm.arg(c, 1), vm.arg(c, 2));
    let mut w = Writer {
        out: Out::default(),
        indent: Vec::new(),
        level: 0,
        replacer: Value::Undefined,
        only: None,
        stack: Vec::new(),
    };
    if vm.is_callable(&replacer) {
        w.replacer = replacer;
    } else if let (Value::Obj(list), true) = (&replacer, super::array::is_list(vm, &replacer)?) {
        let mut keys = Vec::new();
        for i in 0..vm.length(*list)? {
            let v = vm.get_index(*list, i)?;
            let is_name = match &v {
                Value::Str(_) | Value::Num(_) => true,
                Value::Obj(o) => {
                    matches!(vm.heap.kind(*o), Kind::Primitive(Value::Str(_) | Value::Num(_)))
                }
                _ => false,
            };
            if is_name {
                let s = vm.to_str(&v)?;
                let key = vm.to_key(&Value::Str(s))?;
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        w.only = Some(keys);
    }
    let space = match &space {
        Value::Obj(o) if matches!(vm.heap.kind(*o), Kind::Primitive(Value::Num(_))) => {
            Value::Num(vm.to_number(&space)?)
        }
        Value::Obj(o) if matches!(vm.heap.kind(*o), Kind::Primitive(Value::Str(_))) => Value::Str(vm.to_str(&space)?),
        v => v.clone(),
    };
    match space {
        Value::Num(n) => w.indent = vec![32; n.clamp(0.0, 10.0) as usize],
        Value::Str(s) => w.indent = s.units().take(10).collect(),
        _ => {}
    }
    let holder = vm.new_object(Proto::Object, Kind::Ordinary);
    let empty = vm.heap.key("");
    vm.heap.put(holder, empty, v.clone(), Flags::ALL);
    Ok(if w.write(vm, holder, empty, v)? { Value::Str(w.out.finish()) } else { Value::Undefined })
}
