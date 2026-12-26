use super::string::expand;
use crate::heap::{Flags, NO_SHAPE};
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Str, Value};
use crate::vm::{Call, Vm};
use std::rc::Rc;

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("RegExp", 2, construct, Proto::RegExp);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.method(c, "escape", 1, escape);
    let old: [(&str, Native); 19] = [
        ("$1", |vm, _| last(vm, Last::Group(1))),
        ("$2", |vm, _| last(vm, Last::Group(2))),
        ("$3", |vm, _| last(vm, Last::Group(3))),
        ("$4", |vm, _| last(vm, Last::Group(4))),
        ("$5", |vm, _| last(vm, Last::Group(5))),
        ("$6", |vm, _| last(vm, Last::Group(6))),
        ("$7", |vm, _| last(vm, Last::Group(7))),
        ("$8", |vm, _| last(vm, Last::Group(8))),
        ("$9", |vm, _| last(vm, Last::Group(9))),
        ("input", |vm, _| last(vm, Last::Text)),
        ("$_", |vm, _| last(vm, Last::Text)),
        ("lastMatch", |vm, _| last(vm, Last::Group(0))),
        ("$&", |vm, _| last(vm, Last::Group(0))),
        ("lastParen", |vm, _| last(vm, Last::Final)),
        ("$+", |vm, _| last(vm, Last::Final)),
        ("leftContext", |vm, _| last(vm, Last::Before)),
        ("$`", |vm, _| last(vm, Last::Before)),
        ("rightContext", |vm, _| last(vm, Last::After)),
        ("$'", |vm, _| last(vm, Last::After)),
    ];
    for (name, f) in old {
        let key = vm.heap.key(name);
        // Setting them does nothing.
        vm.accessor(c, key, name, f, Some(|_, _| Ok(Value::Undefined)));
    }
    let p = vm.proto(Proto::RegExp);
    vm.methods(p, &[("exec", 1, exec), ("test", 1, test), ("toString", 0, to_string), ("compile", 2, compile)]);
    vm.getter(p, "flags", |vm, c| {
        let this = vm.this(c);
        if !matches!(this, Value::Obj(_)) {
            return Err(vm.wrong_this("get RegExp.prototype.flags"));
        }
        let mut out = String::new();
        for (name, letter) in FLAGS {
            let key = vm.heap.key(name);
            if vm.get_v(&this, key)?.truthy() {
                out.push(letter);
            }
        }
        Ok(vm.text(out))
    });
    vm.getter(p, "source", |vm, c| {
        let this = vm.this(c);
        match regexp(vm, &this) {
            Some(r) if r.source.is_empty() => Ok(Value::str("(?:)")),
            Some(r) => {
                let text = readable(&r.source);
                Ok(Value::Str(text))
            }
            None if this.strict_eq(&Value::Obj(vm.proto(Proto::RegExp))) => Ok(Value::str("(?:)")),
            None => Err(vm.wrong_this("get RegExp.prototype.source")),
        }
    });
    let getters: [(&str, Native); 8] = [
        ("hasIndices", |vm, c| flag(vm, c, 'd')),
        ("global", |vm, c| flag(vm, c, 'g')),
        ("ignoreCase", |vm, c| flag(vm, c, 'i')),
        ("multiline", |vm, c| flag(vm, c, 'm')),
        ("dotAll", |vm, c| flag(vm, c, 's')),
        ("unicode", |vm, c| flag(vm, c, 'u')),
        ("unicodeSets", |vm, c| flag(vm, c, 'v')),
        ("sticky", |vm, c| flag(vm, c, 'y')),
    ];
    getters.into_iter().for_each(|(name, f)| vm.getter(p, name, f));
    vm.method_at(p, k::MATCH, "[Symbol.match]", 1, match_);
    vm.method_at(p, k::MATCH_ALL, "[Symbol.matchAll]", 1, match_all);
    vm.method_at(p, k::REPLACE, "[Symbol.replace]", 2, replace);
    vm.method_at(p, k::SEARCH, "[Symbol.search]", 1, search);
    vm.method_at(p, k::SPLIT, "[Symbol.split]", 2, split);
    let p = vm.proto(Proto::RegExpStringIterator);
    vm.method(p, "next", 0, next_match);
    vm.knows(p, "next", crate::jit::Known::MatchNext);
    vm.tag(p, "RegExp String Iterator");
    let p = vm.proto(Proto::RegExp);
    let names = FLAGS.map(|f| vm.heap.key(f.0));
    let all = names.into_iter().chain([k::EXEC, k::FLAGS, k::CONSTRUCTOR]).map(|key| (p, key)).chain([(c, k::SPECIES)]);
    let all: Vec<_> = all.collect();
    let find = |(o, key)| vm.heap.find(o, key).map(|s| (o, key, s.value));
    vm.regexp_parts.expected = all.into_iter().filter_map(find).collect();
}

/// The source as it could stand between slashes.
fn readable(source: &Str) -> Str {
    let mut out = Vec::with_capacity(source.len());
    let (mut class, mut escaped) = (false, false);
    for u in source.units() {
        let text = match u {
            10 => "n",
            13 => "r",
            0x2028 => "u2028",
            0x2029 => "u2029",
            47 if !class && !escaped => "/",
            _ => {
                match u {
                    91 if !escaped => class = true,
                    93 if !escaped => class = false,
                    _ => {}
                }
                escaped = u == 92 && !escaped;
                out.push(u);
                continue;
            }
        };
        if !escaped {
            out.push(92);
        }
        out.extend(text.encode_utf16());
        escaped = false;
    }
    Str::from_units(&out)
}

const FLAGS: [(&str, char); 8] = [
    ("hasIndices", 'd'),
    ("global", 'g'),
    ("ignoreCase", 'i'),
    ("multiline", 'm'),
    ("dotAll", 's'),
    ("unicode", 'u'),
    ("unicodeSets", 'v'),
    ("sticky", 'y'),
];

fn regexp<'a>(vm: &'a Vm, v: &Value) -> Option<&'a RegExp> {
    match v {
        Value::Obj(o) => match vm.heap.kind(*o) {
            Kind::RegExp(r) => Some(r),
            _ => None,
        },
        _ => None,
    }
}

fn flag(vm: &mut Vm, c: Call, letter: char) -> Res {
    let this = vm.this(c);
    match regexp(vm, &this) {
        Some(r) => Ok(Value::Bool(r.flags.units().any(|u| u == letter as u16))),
        None if this.strict_eq(&Value::Obj(vm.proto(Proto::RegExp))) => Ok(Value::Undefined),
        None => Err(vm.wrong_this("Flag of RegExp.prototype")),
    }
}

impl Vm {
    pub fn new_regexp(&mut self, source: &Str, flags: &Str) -> Res<Obj> {
        let r = self.make_regexp(source, flags)?;
        Ok(self.regexp_object(r))
    }

    pub(crate) fn regexp_object(&mut self, r: RegExp) -> Obj {
        let o = self.new_object(Proto::RegExp, Kind::RegExp(Box::new(r)));
        let (root, whole) = (self.heap.get(o).shape, self.regexp_shape);
        if root == whole.0 && self.heap.is_shape(whole.1) {
            let object = self.heap.get_mut(o);
            object.shape = whole.1;
            object.slots.push(Value::Num(0.0));
            return o;
        }
        self.heap.put(o, k::LAST_INDEX, Value::Num(0.0), Flags::WRITABLE);
        self.regexp_shape = (root, self.heap.get(o).shape);
        o
    }

    pub(crate) fn make_regexp(&mut self, source: &Str, flags: &Str) -> Res<RegExp> {
        match self.regexes.get(source, flags) {
            Ok(program) => Ok(RegExp { source: source.clone(), flags: flags.clone(), program }),
            Err(e) => {
                let m = format!("Invalid regular expression: /{}/{}: {e}", source.to_text(), flags.to_text());
                Err(self.syntax_error(&m))
            }
        }
    }
}

/// Whether something wants to be treated like a regular expression.
pub(crate) fn is_regexp(vm: &mut Vm, v: &Value) -> Res<bool> {
    let Value::Obj(o) = v else { return Ok(false) };
    let m = vm.get(*o, k::MATCH)?;
    Ok(if m.is_undefined() { matches!(vm.heap.kind(*o), Kind::RegExp(_)) } else { m.truthy() })
}

fn construct(vm: &mut Vm, c: Call) -> Res {
    let (pattern, flags) = (vm.arg(c, 0), vm.arg(c, 1));
    let is_like = is_regexp(vm, &pattern)?;
    if c.new_target.is_none() && is_like && flags.is_undefined() {
        let own = vm.get_v(&pattern, k::CONSTRUCTOR)?;
        if own.strict_eq(&Value::Obj(c.callee)) {
            return Ok(pattern);
        }
    }
    let (source, flags) = match regexp(vm, &pattern) {
        Some(r) => {
            let old = (Value::Str(r.source.clone()), Value::Str(r.flags.clone()));
            (old.0, if flags.is_undefined() { old.1 } else { flags })
        }
        None if is_like => {
            let source = vm.get_v(&pattern, k::SOURCE)?;
            (source, if flags.is_undefined() { vm.get_v(&pattern, k::FLAGS)? } else { flags })
        }
        None => (pattern, flags),
    };
    let proto = vm.proto_from(c.new_target.unwrap_or(c.callee), Proto::RegExp)?;
    let r = initialize(vm, &source, &flags)?;
    let o = vm.alloc(Some(proto), Kind::RegExp(Box::new(r)));
    vm.heap.put(o, k::LAST_INDEX, Value::Num(0.0), Flags::WRITABLE);
    Ok(Value::Obj(o))
}

fn initialize(vm: &mut Vm, source: &Value, flags: &Value) -> Res<RegExp> {
    let text = |vm: &mut Vm, v: &Value| if v.is_undefined() { Ok(Str::default()) } else { vm.to_str(v) };
    let (source, flags) = (text(vm, source)?, text(vm, flags)?);
    vm.make_regexp(&source, &flags)
}

fn compile(vm: &mut Vm, c: Call) -> Res {
    let (o, pattern, flags) = (this_regexp(vm, c)?, vm.arg(c, 0), vm.arg(c, 1));
    let (source, flags) = match regexp(vm, &pattern) {
        Some(_) if !flags.is_undefined() => return Err(vm.type_error("Invalid flags for a regular expression")),
        Some(r) => (Value::Str(r.source.clone()), Value::Str(r.flags.clone())),
        None => (pattern, flags),
    };
    let r = initialize(vm, &source, &flags)?;
    *vm.heap.kind_mut(o) = Kind::RegExp(Box::new(r));
    vm.put(o, k::LAST_INDEX, Value::Num(0.0))?;
    Ok(Value::Obj(o))
}

/// Text that means itself in a pattern.
fn escape(vm: &mut Vm, c: Call) -> Res {
    let Value::Str(s) = vm.arg(c, 0) else { return Err(vm.type_error("RegExp.escape needs a string")) };
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + 8);
    let mut push = |t: &str| out.extend(t.encode_utf16());
    for (i, ch) in char::decode_utf16(s.units()).enumerate() {
        match ch {
            Ok(c) if i == 0 && c.is_ascii_alphanumeric() => push(&format!("\\x{:02x}", c as u32)),
            Ok(c) if "^$\\.*+?()[]{}|/".contains(c) => push(&format!("\\{c}")),
            Ok('\t') => push("\\t"),
            Ok('\n') => push("\\n"),
            Ok('\x0B') => push("\\v"),
            Ok('\x0C') => push("\\f"),
            Ok('\r') => push("\\r"),
            Ok(c) if ",-=<>#&!%:;@~'`\"".contains(c) || c.is_whitespace() && c != '\u{85}' || c == '\u{FEFF}' => {
                let n = c as u32;
                push(&if n < 256 { format!("\\x{n:02x}") } else { format!("\\u{n:04x}") });
            }
            Ok(c) => push(c.encode_utf8(&mut [0; 4])),
            Err(e) => push(&format!("\\u{:04x}", e.unpaired_surrogate())),
        }
    }
    Ok(Value::Str(Str::from_units(&out)))
}

/// `RegExp.$1`, `RegExp.lastMatch` and so on.
fn last(vm: &mut Vm, part: Last) -> Res {
    let (s, f) = &vm.last_match;
    if f.is_empty() {
        return Ok(Value::str(""));
    }
    let whole = (f[0].unwrap_or(0), f[1].unwrap_or(0));
    let v = match part {
        Last::Group(i) if i * 2 + 1 < f.len() => group(s, f, i),
        Last::Group(_) => None,
        Last::Text => Some(s.clone()),
        Last::Final => Some(f.len() / 2 - 1).filter(|n| *n > 0).and_then(|n| group(s, f, n)),
        Last::Before => Some(s.slice(0, whole.0)),
        Last::After => Some(s.slice(whole.1, s.len())),
    };
    Ok(Value::Str(v.unwrap_or_default()))
}

enum Last {
    Group(usize),
    Text,
    Final,
    Before,
    After,
}

/// The first values of properties that built-in functions would look up.
#[derive(Default)]
pub(crate) struct Parts {
    expected: Vec<(Obj, crate::value::Key, Value)>,
    /// Where they are, as long as no prototype changes its form.
    known: Option<(u32, u32, Vec<usize>)>,
    /// The form of a new regular expression.
    shape: u32,
}

/// Whether nobody could notice that the steps of the standard are not done
/// one by one: nothing about this object or its prototype was changed.
fn is_plain(vm: &mut Vm, o: Obj) -> bool {
    if !matches!(vm.heap.kind(o), Kind::RegExp(_)) {
        return false;
    }
    let now = (vm.heap.generation, vm.heap.epoch);
    if vm.regexp_parts.known.as_ref().is_none_or(|k| (k.0, k.1) != now) {
        let find = |(o, key, _): &(Obj, crate::value::Key, Value)| {
            let shape = vm.heap.get(*o).shape;
            (shape != NO_SHAPE).then(|| vm.heap.slot_in_shape(shape, *key)).flatten().map(|s| s.0)
        };
        let Some(places) = vm.regexp_parts.expected.iter().map(find).collect::<Option<Vec<_>>>() else { return false };
        let p = vm.proto(Proto::RegExp);
        let new = vm.heap.alloc(Some(p), Kind::Ordinary);
        vm.heap.put(new, k::LAST_INDEX, Value::Num(0.0), Flags::WRITABLE);
        vm.regexp_parts.shape = vm.heap.get(new).shape;
        vm.regexp_parts.known = Some((now.0, vm.heap.epoch, places));
    }
    let parts = &vm.regexp_parts;
    let Some((.., places)) = &parts.known else { return false };
    let same = |(e, i): (&(Obj, crate::value::Key, Value), &usize)| match (&vm.heap.get(e.0).slots[*i], &e.2) {
        (Value::Accessor(a, _), Value::Accessor(b, _)) => a == b,
        (a, b) => a.strict_eq(b),
    };
    vm.heap.get(o).shape == parts.shape && parts.expected.iter().zip(places).all(same)
}

type Found = Option<Vec<Option<usize>>>;

/// Runs the pattern, honouring and updating `lastIndex`.
fn run(vm: &mut Vm, o: Obj, s: &Str) -> Res<Found> {
    let Some(r) = regexp(vm, &Value::Obj(o)) else { return Err(vm.wrong_this("RegExp.prototype.exec")) };
    let program = r.program.clone();
    let moving = program.options.global || program.options.sticky;
    let last = match vm.heap.first_slot(o, k::LAST_INDEX) {
        Some(Value::Num(n)) if *n >= 0.0 && n.fract() == 0.0 && *n < 1e15 => {
            if moving {
                *n as usize
            } else {
                0
            }
        }
        _ => {
            let last = vm.get(o, k::LAST_INDEX)?;
            // Asked for in any case, as somebody may notice.
            let last = vm.to_length(&last)?;
            if moving { last } else { 0 }
        }
    };
    if last > s.len() {
        // Only with one of these flags it can be more than 0.
        vm.put(o, k::LAST_INDEX, Value::Num(0.0))?;
        return Ok(None);
    }
    // Mostly the same text is searched again and again.
    let text = match &vm.searched {
        Some((t, units)) if t.ptr_eq(s) => units.clone(),
        _ => {
            let units = Rc::new(s.to_units());
            vm.searched = Some((s.clone(), units.clone()));
            units
        }
    };
    let Ok(found) = program.exec(&text, last) else {
        return Err(vm.error(Proto::Error, "Regular expression takes too long"));
    };
    if moving {
        let next = found.as_ref().and_then(|f| f[1]).unwrap_or(0);
        if !vm.heap.set_first_slot(o, k::LAST_INDEX, Value::from(next)) {
            vm.put(o, k::LAST_INDEX, Value::from(next))?;
        }
    }
    if let Some(f) = &found {
        if !vm.last_match.0.ptr_eq(s) {
            vm.last_match.0 = s.clone();
        }
        vm.last_match.1.clone_from(f);
    }
    Ok(found)
}

fn group(s: &Str, f: &[Option<usize>], i: usize) -> Option<Str> {
    Some(s.slice(f[i * 2]?, f[i * 2 + 1]?))
}

/// Several groups may share a name; at most one of them has a value.
fn named_groups(vm: &mut Vm, names: &[(String, u32)], value: impl Fn(usize) -> Value) -> Value {
    let g = vm.alloc(None, Kind::Ordinary);
    for (n, i) in names {
        let key = vm.heap.key(n);
        let v = value(*i as usize);
        if !v.is_undefined() || !vm.heap.has(g, key) {
            vm.heap.put(g, key, v, Flags::ALL);
        }
    }
    Value::Obj(g)
}

/// The array that `exec` returns.
fn result(vm: &mut Vm, o: Obj, s: &Str, f: &[Option<usize>]) -> Value {
    let count = f.len() / 2;
    let items = (0..count).map(|i| group(s, f, i).map_or(Value::Undefined, Value::Str)).collect();
    let is_plain = regexp(vm, &Value::Obj(o)).is_some_and(|r| r.program.names.is_empty() && !r.program.options.indices);
    let (generation, shape) = vm.match_shape;
    if is_plain && generation == vm.heap.generation {
        let a = vm.heap.alloc_shaped(shape, Kind::Array(items));
        vm.heap.get_mut(a).slots = vec![Value::from(f[0].unwrap_or(0)), Value::Str(s.clone()), Value::Undefined].into();
        return vm.keep(Value::Obj(a));
    }
    let a = vm.new_array(items);
    vm.heap.put(a, k::INDEX, Value::from(f[0].unwrap_or(0)), Flags::ALL);
    vm.heap.put(a, k::INPUT, Value::Str(s.clone()), Flags::ALL);
    let (names, indices) = match regexp(vm, &Value::Obj(o)) {
        Some(r) => (r.program.names.clone(), r.program.options.indices),
        None => (Vec::new(), false),
    };
    let mut groups = Value::Undefined;
    if !names.is_empty() {
        groups = named_groups(vm, &names, |i| group(s, f, i).map_or(Value::Undefined, Value::Str));
    }
    vm.heap.put(a, k::GROUPS, groups, Flags::ALL);
    if !indices && vm.heap.get(a).slots.len() == 3 && vm.heap.get(a).shape != NO_SHAPE {
        vm.match_shape = (vm.heap.generation, vm.heap.get(a).shape);
    }
    if indices {
        let pairs = (0..count).map(|i| match (f[i * 2], f[i * 2 + 1]) {
            (Some(a), Some(b)) => Value::Obj(vm.new_array(vec![Value::from(a), Value::from(b)])),
            _ => Value::Undefined,
        });
        let pairs: Vec<Value> = pairs.collect();
        let list = vm.new_array(pairs.clone());
        let mut groups = Value::Undefined;
        if !names.is_empty() {
            groups = named_groups(vm, &names, |i| pairs[i].clone());
        }
        vm.heap.put(list, k::GROUPS, groups, Flags::ALL);
        vm.heap.put(a, k::INDICES, Value::Obj(list), Flags::ALL);
    }
    Value::Obj(a)
}

fn this_regexp(vm: &mut Vm, c: Call) -> Res<Obj> {
    match vm.this(c) {
        Value::Obj(o) if matches!(vm.heap.kind(o), Kind::RegExp(_)) => Ok(o),
        _ => Err(vm.wrong_this("Method of RegExp")),
    }
}

fn exec(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = (this_regexp(vm, c)?, vm.arg(c, 0));
    let s = vm.to_str(&s)?;
    Ok(match run(vm, o, &s)? {
        Some(f) => result(vm, o, &s, &f),
        None => Value::Null,
    })
}

/// Calls `exec`, whatever that is.
fn exec_any(vm: &mut Vm, o: Obj, s: &Str) -> Res {
    let f = vm.get(o, k::EXEC)?;
    if vm.is_callable(&f) {
        let r = vm.call(&f, Value::Obj(o), &[Value::Str(s.clone())])?;
        return match r {
            Value::Obj(_) | Value::Null => Ok(r),
            _ => Err(vm.type_error("exec must return an object or null")),
        };
    }
    if !matches!(vm.heap.kind(o), Kind::RegExp(_)) {
        return Err(vm.wrong_this("Method of RegExp"));
    }
    Ok(match run(vm, o, s)? {
        Some(f) => result(vm, o, s, &f),
        None => Value::Null,
    })
}

/// Any object may borrow the methods.
fn this_any(vm: &mut Vm, c: Call) -> Res<(Obj, Str)> {
    let (Value::Obj(o), s) = (vm.this(c), vm.arg(c, 0)) else { return Err(vm.wrong_this("Method of RegExp")) };
    Ok((o, vm.to_str(&s)?))
}

fn test(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = this_any(vm, c)?;
    if is_plain(vm, o) {
        return Ok(Value::Bool(run(vm, o, &s)?.is_some()));
    }
    Ok(Value::Bool(!exec_any(vm, o, &s)?.is_nullish()))
}

fn to_string(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    if !matches!(this, Value::Obj(_)) {
        return Err(vm.wrong_this("RegExp.prototype.toString"));
    }
    let source = vm.get_v(&this, k::SOURCE)?;
    let source = vm.to_str(&source)?;
    let flags = vm.get_v(&this, k::FLAGS)?;
    let flags = vm.to_str(&flags)?;
    let mut out = vec![47];
    out.extend(source.units());
    out.push(47);
    out.extend(flags.units());
    Ok(Value::Str(Str::from_units(&out)))
}

fn options(vm: &Vm, o: Obj) -> crate::regex::Options {
    regexp(vm, &Value::Obj(o)).map(|r| r.program.options).unwrap_or_default()
}

/// The position after the character at `at`.
fn after(s: &Str, at: usize, unicode: bool) -> usize {
    at + if unicode && at < s.len() { s.code_point(at).1 } else { 1 }
}

/// Steps over an empty match, or the search would never end.
fn step_over(vm: &mut Vm, o: Obj, s: &Str, f: &[Option<usize>]) -> Res<()> {
    if f[0] == f[1] {
        let next = after(s, f[1].unwrap_or(0), options(vm, o).unicode);
        vm.put(o, k::LAST_INDEX, Value::from(next))?;
    }
    Ok(())
}

/// The same for a result of `exec_any`, whose text is `found`.
fn step_over_any(vm: &mut Vm, o: Obj, s: &Str, found: &Str, unicode: bool) -> Res<()> {
    if found.is_empty() {
        let at = vm.get(o, k::LAST_INDEX)?;
        let at = vm.to_length(&at)?;
        vm.put(o, k::LAST_INDEX, Value::from(after(s, at, unicode)))?;
    }
    Ok(())
}

fn text_of_flags(vm: &mut Vm, o: Obj) -> Res<Str> {
    let flags = vm.get(o, k::FLAGS)?;
    vm.to_str(&flags)
}

fn has(flags: &Str, letters: &str) -> bool {
    flags.units().any(|u| letters.encode_utf16().any(|l| l == u))
}

fn every_match(vm: &mut Vm, o: Obj, s: &Str) -> Res<Vec<Vec<Option<usize>>>> {
    if !options(vm, o).global {
        return Ok(run(vm, o, s)?.into_iter().collect());
    }
    vm.put(o, k::LAST_INDEX, Value::Num(0.0))?;
    let mut out = Vec::new();
    while let Some(f) = run(vm, o, s)? {
        step_over(vm, o, s, &f)?;
        out.push(f);
    }
    Ok(out)
}

fn match_(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = this_any(vm, c)?;
    if !is_plain(vm, o) {
        let flags = text_of_flags(vm, o)?;
        if !has(&flags, "g") {
            return exec_any(vm, o, &s);
        }
        vm.put(o, k::LAST_INDEX, Value::Num(0.0))?;
        let mut items = Vec::new();
        loop {
            let r = exec_any(vm, o, &s)?;
            if r.is_nullish() {
                break;
            }
            let text = vm.get_index_v(&r, 0)?;
            let text = vm.to_str(&text)?;
            step_over_any(vm, o, &s, &text, has(&flags, "uv"))?;
            items.push(Value::Str(text));
            vm.breathe()?;
        }
        return Ok(if items.is_empty() { Value::Null } else { Value::Obj(vm.new_array(items)) });
    }
    if !options(vm, o).global {
        return exec_any(vm, o, &s);
    }
    let all = every_match(vm, o, &s)?;
    if all.is_empty() {
        return Ok(Value::Null);
    }
    let items = all.iter().map(|f| group(&s, f, 0).map_or(Value::Undefined, Value::Str)).collect();
    Ok(Value::Obj(vm.new_array(items)))
}

fn match_all(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = this_any(vm, c)?;
    let (copy, flags) = if is_plain(vm, o) {
        let Some(r) = regexp(vm, &Value::Obj(o)) else { return Ok(Value::Undefined) };
        let (source, flags) = (r.source.clone(), r.flags.clone());
        (vm.new_regexp(&source, &flags)?, flags)
    } else {
        // The constructor comes before the flags.
        let species = vm.species(o, Proto::RegExp)?;
        let flags = text_of_flags(vm, o)?;
        let copy = match species {
            Some(c) => vm.construct(&c, &[Value::Obj(o), Value::Str(flags.clone())], None)?.as_obj(),
            None => Some(copy_of_plain(vm, o, &flags)?),
        };
        (copy.ok_or_else(|| vm.type_error("Species constructor did not return an object"))?, flags)
    };
    let last = vm.get(o, k::LAST_INDEX)?;
    let last = vm.to_length(&last)?;
    vm.put(copy, k::LAST_INDEX, Value::from(last))?;
    let p = vm.proto(Proto::RegExpStringIterator);
    let (global, unicode) = (Value::Bool(has(&flags, "g")), Value::Bool(has(&flags, "uv")));
    let slots = Kind::Slots(Tag::Matches, vec![Value::Obj(copy), Value::Str(s), global, unicode]);
    Ok(Value::Obj(vm.alloc(Some(p), slots)))
}

/// With the usual constructor.
fn copy_of_plain(vm: &mut Vm, o: Obj, flags: &Str) -> Res<Obj> {
    let like = is_regexp(vm, &Value::Obj(o))?;
    let source = match regexp(vm, &Value::Obj(o)) {
        Some(r) => Value::Str(r.source.clone()),
        None if like => vm.get(o, k::SOURCE)?,
        None => Value::Obj(o),
    };
    let r = initialize(vm, &source, &Value::Str(flags.clone()))?;
    let o = vm.new_object(Proto::RegExp, Kind::RegExp(Box::new(r)));
    vm.heap.put(o, k::LAST_INDEX, Value::Num(0.0), Flags::WRITABLE);
    Ok(o)
}

fn next_match(vm: &mut Vm, c: Call) -> Res {
    let Value::Obj(i) = vm.this(c) else { return Err(vm.wrong_this("next")) };
    if !matches!(vm.heap.kind(i), Kind::Slots(Tag::Matches, _)) {
        return Err(vm.wrong_this("%RegExpStringIteratorPrototype%.next"));
    }
    let v = advance(vm, i)?;
    let done = v.is_none();
    Ok(vm.step_object(v.unwrap_or_default(), done))
}

/// The next match of `matchAll`.
pub(crate) fn advance(vm: &mut Vm, i: Obj) -> Res<Option<Value>> {
    let Kind::Slots(Tag::Matches, slots) = vm.heap.kind(i) else { return Ok(None) };
    let [Value::Obj(o), Value::Str(s), Value::Bool(global), Value::Bool(unicode)] = &slots[..] else { return Ok(None) };
    let (o, s, global, unicode) = (*o, s.clone(), *global, *unicode);
    let end = |vm: &mut Vm| {
        if let Kind::Slots(_, slots) = vm.heap.kind_mut(i) {
            slots.clear();
        }
    };
    if is_plain(vm, o) {
        let Some(f) = run(vm, o, &s)? else {
            end(vm);
            return Ok(None);
        };
        if global {
            step_over(vm, o, &s, &f)?
        } else {
            end(vm)
        }
        return Ok(Some(result(vm, o, &s, &f)));
    }
    let r = exec_any(vm, o, &s)?;
    if r.is_nullish() {
        end(vm);
        return Ok(None);
    }
    if global {
        let text = vm.get_index_v(&r, 0)?;
        let text = vm.to_str(&text)?;
        step_over_any(vm, o, &s, &text, unicode)?;
    } else {
        end(vm);
    }
    Ok(Some(r))
}

/// One match as `replace` sees it.
struct Hit {
    start: usize,
    end: usize,
    text: Str,
    groups: Vec<Option<Str>>,
    /// The object with the names, if there are any.
    named: Value,
}

fn replace(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = this_any(vm, c)?;
    let with = vm.arg(c, 1);
    let is_function = vm.is_callable(&with);
    let template = if is_function { Str::default() } else { vm.to_str(&with)? };
    let mut out: Vec<u16> = Vec::with_capacity(s.len());
    let mut last = 0;
    if is_plain(vm, o) {
        let names = regexp(vm, &Value::Obj(o)).map(|r| r.program.names.clone()).unwrap_or_default();
        let all = every_match(vm, o, &s)?;
        if all.is_empty() {
            return Ok(Value::Str(s));
        }
        // Most often some text takes the place of the matches as it is.
        if !is_function && !has(&template, "$") {
            let mut out = super::json::Out::default();
            for f in &all {
                let (start, end) = (f[0].unwrap_or(0), f[1].unwrap_or(0));
                out.part(&s, last, start);
                out.part(&template, 0, template.len());
                last = end;
                vm.fits(out.len())?;
            }
            out.part(&s, last, s.len());
            vm.heap.debt += out.len();
            return Ok(Value::Str(out.finish()));
        }
        for f in &all {
            let (start, end) = (f[0].unwrap_or(0), f[1].unwrap_or(0));
            let groups: Vec<Option<Str>> = (1..f.len() / 2).map(|i| group(&s, f, i)).collect();
            let mut named = Value::Undefined;
            if !names.is_empty() {
                named = named_groups(vm, &names, |i| groups[i - 1].clone().map_or(Value::Undefined, Value::Str));
            }
            let hit = Hit { start, end, text: s.slice(start, end), groups, named };
            put(vm, &hit, &s, &with, if is_function { None } else { Some(&template) }, &mut last, &mut out)?;
        }
    } else {
        let flags = text_of_flags(vm, o)?;
        let global = has(&flags, "g");
        if global {
            vm.put(o, k::LAST_INDEX, Value::Num(0.0))?;
        }
        let mut results = Vec::new();
        loop {
            let r = exec_any(vm, o, &s)?;
            if r.is_nullish() {
                break;
            }
            results.push(vm.keep(r.clone()));
            if !global {
                break;
            }
            let text = vm.get_index_v(&r, 0)?;
            let text = vm.to_str(&text)?;
            step_over_any(vm, o, &s, &text, has(&flags, "uv"))?;
            vm.breathe()?;
        }
        for r in results {
            let hit = read_hit(vm, &r, &s)?;
            put(vm, &hit, &s, &with, if is_function { None } else { Some(&template) }, &mut last, &mut out)?;
        }
    }
    out.extend(s.slice(last.min(s.len()), s.len()).units());
    vm.heap.debt += out.len();
    Ok(Value::Str(Str::from_units(&out)))
}

/// Reads what some `exec` returned.
fn read_hit(vm: &mut Vm, r: &Value, s: &Str) -> Res<Hit> {
    let Value::Obj(o) = r else { return Err(vm.type_error("exec must return an object")) };
    let count = vm.length(*o)?.max(1) - 1;
    let text = vm.get_index(*o, 0)?;
    let text = vm.to_str(&text)?;
    let start = vm.get(*o, k::INDEX)?;
    let start = vm.to_integer(&start)?.clamp(0.0, s.len() as f64) as usize;
    let mut groups = Vec::new();
    for i in 1..=count {
        let g = vm.get_index(*o, i)?;
        groups.push(if g.is_undefined() { None } else { Some(vm.to_str(&g)?) });
        vm.breathe()?;
    }
    let named = vm.get(*o, k::GROUPS)?;
    Ok(Hit { start, end: start + text.len(), text, groups, named })
}

/// Adds the text since the last match and what replaces this one.
fn put(
    vm: &mut Vm,
    hit: &Hit,
    s: &Str,
    with: &Value,
    template: Option<&Str>,
    last: &mut usize,
    out: &mut Vec<u16>,
) -> Res<()> {
    vm.fits(out.len())?;
    vm.breathe()?;
    let mut own = Vec::new();
    match template {
        Some(t) => {
            let named = if hit.named.is_undefined() { None } else { Some(vm.to_object(&hit.named)?) };
            expand(vm, t, s, (hit.start, &hit.text), &hit.groups, named, &mut own)?;
        }
        None => {
            let mut args = vec![Value::Str(hit.text.clone())];
            args.extend(hit.groups.iter().map(|g| g.clone().map_or(Value::Undefined, Value::Str)));
            args.push(Value::from(hit.start));
            args.push(Value::Str(s.clone()));
            if !hit.named.is_undefined() {
                args.push(hit.named.clone());
            }
            let r = vm.call(with, Value::Undefined, &args)?;
            own.extend(vm.to_str(&r)?.units());
        }
    }
    if hit.start >= *last {
        out.extend(s.slice(*last, hit.start).units());
        out.extend(own);
        *last = hit.end;
    }
    Ok(())
}

fn search(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = this_any(vm, c)?;
    let before = vm.get(o, k::LAST_INDEX)?;
    let zero = Value::Num(0.0);
    if !before.same_value(&zero) {
        vm.put(o, k::LAST_INDEX, zero)?;
    }
    let plain = is_plain(vm, o);
    let r = if plain {
        run(vm, o, &s)?.and_then(|f| f[0]).map_or(Value::Num(-1.0), Value::from)
    } else {
        exec_any(vm, o, &s)?
    };
    let now = vm.get(o, k::LAST_INDEX)?;
    if !now.same_value(&before) {
        vm.put(o, k::LAST_INDEX, before)?;
    }
    match r {
        Value::Obj(r) if !plain => vm.get(r, k::INDEX),
        Value::Null => Ok(Value::Num(-1.0)),
        r => Ok(r),
    }
}

fn split(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = this_any(vm, c)?;
    let limit = vm.arg(c, 1);
    if !is_plain(vm, o) {
        return split_any(vm, o, &s, &limit);
    }
    let Some(r) = regexp(vm, &Value::Obj(o)) else { return Ok(Value::Undefined) };
    let program = r.program.clone();
    let limit = if limit.is_undefined() { u32::MAX } else { vm.to_int32(&limit)? as u32 } as usize;
    let text = s.to_units();
    let mut out = Vec::new();
    let (mut last, mut at) = (0, 0);
    let too_long = |vm: &mut Vm| vm.error(Proto::Error, "Regular expression takes too long");
    if text.is_empty() || limit == 0 {
        let hit = limit == 0 || program.exec(&text, 0).map_err(|_| too_long(vm))?.is_some();
        let items = if hit { Vec::new() } else { vec![Value::Str(s)] };
        return Ok(Value::Obj(vm.new_array(items)));
    }
    while at < text.len() && out.len() < limit {
        let Some(f) = program.exec(&text, at).map_err(|_| too_long(vm))? else { break };
        let (start, end) = (f[0].unwrap_or(0), f[1].unwrap_or(0));
        if start >= text.len() {
            break;
        }
        // Empty matches separate characters, but not at the ends.
        if end == last || end == start && start == last {
            at = after(&s, start.max(at), program.options.unicode);
            continue;
        }
        out.push(Value::Str(s.slice(last, start)));
        for i in 1..f.len() / 2 {
            out.push(group(&s, &f, i).map_or(Value::Undefined, Value::Str));
        }
        last = end;
        at = end;
    }
    if out.len() < limit {
        out.push(Value::Str(s.slice(last, s.len())));
    }
    out.truncate(limit);
    Ok(Value::Obj(vm.new_array(out)))
}

/// Step by step, as something may listen.
fn split_any(vm: &mut Vm, o: Obj, s: &Str, limit: &Value) -> Res {
    let species = vm.species(o, Proto::RegExp)?;
    let flags = text_of_flags(vm, o)?;
    let sticky = if has(&flags, "y") { flags.clone() } else { vm.concat(&flags, &Str::new("y"))? };
    let splitter = match species {
        Some(c) => vm.construct(&c, &[Value::Obj(o), Value::Str(sticky)], None)?.as_obj(),
        None => Some(copy_of_plain(vm, o, &sticky)?),
    };
    let splitter = splitter.ok_or_else(|| vm.type_error("Species constructor did not return an object"))?;
    let limit = if limit.is_undefined() { u32::MAX } else { vm.to_int32(limit)? as u32 } as usize;
    if limit == 0 {
        return Ok(Value::Obj(vm.new_array(Vec::new())));
    }
    if s.is_empty() {
        let hit = !exec_any(vm, splitter, s)?.is_nullish();
        let items = if hit { Vec::new() } else { vec![Value::Str(s.clone())] };
        return Ok(Value::Obj(vm.new_array(items)));
    }
    let mut out = Vec::new();
    let (mut last, mut at) = (0, 0);
    while at < s.len() {
        vm.breathe()?;
        vm.put(splitter, k::LAST_INDEX, Value::from(at))?;
        let r = exec_any(vm, splitter, s)?;
        let Value::Obj(r) = r else {
            at = after(s, at, has(&flags, "uv"));
            continue;
        };
        let end = vm.get(splitter, k::LAST_INDEX)?;
        let end = vm.to_length(&end)?.min(s.len());
        if end == last {
            at = after(s, at, has(&flags, "uv"));
            continue;
        }
        out.push(Value::Str(s.slice(last, at)));
        if out.len() == limit {
            return Ok(Value::Obj(vm.new_array(out)));
        }
        last = end;
        let count = vm.length(r)?.max(1) - 1;
        for i in 1..=count {
            let g = vm.get_index(r, i)?;
            out.push(vm.keep(g));
            if out.len() == limit {
                return Ok(Value::Obj(vm.new_array(out)));
            }
        }
        at = last;
    }
    out.push(Value::Str(s.slice(last, s.len())));
    Ok(Value::Obj(vm.new_array(out)))
}
