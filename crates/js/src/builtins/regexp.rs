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
    let p = vm.proto(Proto::RegExp);
    vm.methods(p, &[("exec", 1, exec), ("test", 1, test), ("toString", 0, to_string), ("compile", 2, compile)]);
    vm.getter(p, "flags", |vm, c| {
        let this = vm.this(c);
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
        Ok(match regexp(vm, &this) {
            Some(r) if r.source.is_empty() => Value::str("(?:)"),
            Some(r) => {
                let text = r.source.to_text();
                let text = if text.contains('/') && !text.contains("\\/") { text.replace('/', "\\/") } else { text };
                vm.text(text.replace('\n', "\\n"))
            }
            None => Value::str("(?:)"),
        })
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
    Ok(regexp(vm, &this).map_or(Value::Undefined, |r| Value::Bool(r.flags.units().any(|u| u == letter as u16))))
}

impl Vm {
    pub fn new_regexp(&mut self, source: &Str, flags: &Str) -> Res<Obj> {
        let r = self.make_regexp(source, flags)?;
        let o = self.new_object(Proto::RegExp, Kind::RegExp(Box::new(r)));
        self.heap.put(o, k::LAST_INDEX, Value::Num(0.0), Flags::WRITABLE);
        Ok(o)
    }

    fn make_regexp(&mut self, source: &Str, flags: &Str) -> Res<RegExp> {
        match self.regexes.get(source, flags) {
            Ok(program) => Ok(RegExp { source: source.clone(), flags: flags.clone(), program }),
            Err(e) => {
                let m = format!("Invalid regular expression: /{}/{}: {e}", source.to_text(), flags.to_text());
                Err(self.syntax_error(&m))
            }
        }
    }
}

fn source_and_flags(vm: &mut Vm, c: Call) -> Res<(Str, Str)> {
    let (pattern, flags) = (vm.arg(c, 0), vm.arg(c, 1));
    let (source, old) = match regexp(vm, &pattern) {
        Some(r) => (r.source.clone(), Some(r.flags.clone())),
        None if pattern.is_undefined() => (Str::default(), None),
        None => (vm.to_str(&pattern)?, None),
    };
    let flags = if flags.is_undefined() { old.unwrap_or_default() } else { vm.to_str(&flags)? };
    Ok((source, flags))
}

fn construct(vm: &mut Vm, c: Call) -> Res {
    let pattern = vm.arg(c, 0);
    if c.new_target.is_none() && regexp(vm, &pattern).is_some() && vm.arg(c, 1).is_undefined() {
        return Ok(pattern);
    }
    let (source, flags) = source_and_flags(vm, c)?;
    let r = vm.make_regexp(&source, &flags)?;
    let o = vm.new_for(c, Proto::RegExp, Kind::RegExp(Box::new(r)))?;
    vm.heap.put(o, k::LAST_INDEX, Value::Num(0.0), Flags::WRITABLE);
    Ok(Value::Obj(o))
}

fn compile(vm: &mut Vm, c: Call) -> Res {
    let (source, flags) = source_and_flags(vm, c)?;
    let r = vm.make_regexp(&source, &flags)?;
    let Value::Obj(o) = vm.this(c) else { return Err(vm.wrong_this("RegExp.prototype.compile")) };
    *vm.heap.kind_mut(o) = Kind::RegExp(Box::new(r));
    vm.put(o, k::LAST_INDEX, Value::Num(0.0))?;
    Ok(Value::Obj(o))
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
    Ok(found)
}

fn group(s: &Str, f: &[Option<usize>], i: usize) -> Option<Str> {
    Some(s.slice(f[i * 2]?, f[i * 2 + 1]?))
}

/// The array that `exec` returns.
fn result(vm: &mut Vm, o: Obj, s: &Str, f: &[Option<usize>]) -> Value {
    let count = f.len() / 2;
    let items = (0..count).map(|i| group(s, f, i).map_or(Value::Undefined, Value::Str)).collect();
    let is_plain = regexp(vm, &Value::Obj(o)).is_some_and(|r| r.program.names.is_empty() && !r.program.options.indices);
    let (generation, shape) = vm.match_shape;
    if is_plain && generation == vm.heap.generation {
        let a = vm.heap.alloc_shaped(shape, Kind::Array(items));
        vm.heap.get_mut(a).slots = vec![Value::from(f[0].unwrap_or(0)), Value::Str(s.clone()), Value::Undefined];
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
        let g = vm.alloc(None, Kind::Ordinary);
        for (n, i) in &names {
            let key = vm.heap.key(n);
            let v = group(s, f, *i as usize).map_or(Value::Undefined, Value::Str);
            vm.heap.put(g, key, v, Flags::ALL);
        }
        groups = Value::Obj(g);
    }
    vm.heap.put(a, k::GROUPS, groups, Flags::ALL);
    if vm.heap.get(a).slots.len() == 3 && vm.heap.get(a).shape != NO_SHAPE {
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
            let g = vm.alloc(None, Kind::Ordinary);
            for (n, i) in &names {
                let key = vm.heap.key(n);
                vm.heap.put(g, key, pairs[*i as usize].clone(), Flags::ALL);
            }
            groups = Value::Obj(g);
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

/// Whether nobody replaced `exec`, as almost always.
fn untouched(vm: &mut Vm, o: Obj) -> Res<bool> {
    let f = vm.get(o, k::EXEC)?;
    Ok(matches!(&f, Value::Obj(f) if matches!(vm.heap.kind(*f), Kind::Native(_)))
        && matches!(vm.heap.kind(o), Kind::RegExp(_)))
}

fn test(vm: &mut Vm, c: Call) -> Res {
    let (Value::Obj(o), s) = (vm.this(c), vm.arg(c, 0)) else { return Err(vm.wrong_this("RegExp.prototype.test")) };
    let s = vm.to_str(&s)?;
    if untouched(vm, o)? {
        return Ok(Value::Bool(run(vm, o, &s)?.is_some()));
    }
    let r = vm.call_method(&Value::Obj(o), k::EXEC, &[Value::Str(s)])?;
    Ok(Value::Bool(!r.is_nullish()))
}

fn to_string(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    let (source, flags) = (vm.get_v(&this, k::SOURCE)?, vm.get_v(&this, k::FLAGS)?);
    let (source, flags) = (vm.to_str(&source)?.to_text(), vm.to_str(&flags)?.to_text());
    Ok(vm.text(format!("/{source}/{flags}")))
}

fn options(vm: &Vm, o: Obj) -> crate::regex::Options {
    regexp(vm, &Value::Obj(o)).map(|r| r.program.options).unwrap_or_default()
}

/// Steps over an empty match, or the search would never end.
fn step_over(vm: &mut Vm, o: Obj, s: &Str, f: &[Option<usize>]) -> Res<()> {
    if f[0] == f[1] {
        let at = f[1].unwrap_or(0);
        let step = if options(vm, o).unicode && at < s.len() { s.code_point(at).1 } else { 1 };
        vm.put(o, k::LAST_INDEX, Value::from(at + step))?;
    }
    Ok(())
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
    let (o, s) = (this_regexp(vm, c)?, vm.arg(c, 0));
    let s = vm.to_str(&s)?;
    if !options(vm, o).global {
        return vm.call_method(&Value::Obj(o), k::EXEC, &[Value::Str(s)]);
    }
    let all = every_match(vm, o, &s)?;
    if all.is_empty() {
        return Ok(Value::Null);
    }
    let items = all.iter().map(|f| group(&s, f, 0).map_or(Value::Undefined, Value::Str)).collect();
    Ok(Value::Obj(vm.new_array(items)))
}

fn match_all(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = (this_regexp(vm, c)?, vm.arg(c, 0));
    let s = vm.to_str(&s)?;
    let Some(r) = regexp(vm, &Value::Obj(o)) else { return Ok(Value::Undefined) };
    let (source, flags) = (r.source.clone(), r.flags.clone());
    // Works on a copy, so nobody can disturb it.
    let copy = vm.new_regexp(&source, &flags)?;
    let last = vm.get(o, k::LAST_INDEX)?;
    vm.put(copy, k::LAST_INDEX, last)?;
    let p = vm.proto(Proto::RegExpStringIterator);
    let i = vm.alloc(Some(p), Kind::Ordinary);
    let (a, b) = (vm.heap.atoms.private(Str::new("r")), vm.heap.atoms.private(Str::new("s")));
    let _ = (a, b);
    vm.heap.put(i, k::SOURCE, Value::Obj(copy), Flags::NONE);
    vm.heap.put(i, k::INPUT, Value::Str(s), Flags::NONE);
    Ok(Value::Obj(i))
}

fn next_match(vm: &mut Vm, c: Call) -> Res {
    let Value::Obj(i) = vm.this(c) else { return Err(vm.wrong_this("next")) };
    let v = advance(vm, i)?;
    let done = v.is_none();
    Ok(vm.step_object(v.unwrap_or_default(), done))
}

/// The next match of `matchAll`.
pub(crate) fn advance(vm: &mut Vm, i: Obj) -> Res<Option<Value>> {
    let parts = (vm.heap.find(i, k::SOURCE).map(|s| s.value), vm.heap.find(i, k::INPUT).map(|s| s.value));
    let (Some(Value::Obj(o)), Some(Value::Str(s))) = parts else {
        return Ok(None);
    };
    let Some(f) = run(vm, o, &s)? else {
        vm.heap.put(i, k::SOURCE, Value::Undefined, Flags::NONE);
        return Ok(None);
    };
    if options(vm, o).global {
        step_over(vm, o, &s, &f)?;
    } else {
        vm.heap.put(i, k::SOURCE, Value::Undefined, Flags::NONE);
    }
    Ok(Some(result(vm, o, &s, &f)))
}

fn replace(vm: &mut Vm, c: Call) -> Res {
    let (o, s, with) = (this_regexp(vm, c)?, vm.arg(c, 0), vm.arg(c, 1));
    let s = vm.to_str(&s)?;
    let is_function = vm.is_callable(&with);
    let template = if is_function { Str::default() } else { vm.to_str(&with)? };
    let names = regexp(vm, &Value::Obj(o)).map(|r| r.program.names.clone()).unwrap_or_default();
    let all = every_match(vm, o, &s)?;
    if all.is_empty() {
        return Ok(Value::Str(s));
    }
    let mut out: Vec<u16> = Vec::with_capacity(s.len());
    let mut last = 0;
    for f in &all {
        let (start, end) = (f[0].unwrap_or(0), f[1].unwrap_or(0));
        if start < last {
            continue;
        }
        vm.fits(out.len())?;
        vm.breathe()?;
        out.extend(s.slice(last, start).units());
        last = end;
        let groups: Vec<Option<Str>> = (1..f.len() / 2).map(|i| group(&s, f, i)).collect();
        if !is_function {
            let named = |n: &str| {
                let i = names.iter().find(|x| x.0 == n).map(|x| x.1 as usize)?;
                Some(groups[i - 1].clone().unwrap_or_default())
            };
            let nobody = |_: &str| None;
            let named: &dyn Fn(&str) -> Option<Str> = if names.is_empty() { &nobody } else { &named };
            expand(&template, &s, start, end, &groups, named, &mut out);
            continue;
        }
        let mut args = vec![Value::Str(s.slice(start, end))];
        args.extend(groups.iter().map(|g| g.clone().map_or(Value::Undefined, Value::Str)));
        args.push(Value::from(start));
        args.push(Value::Str(s.clone()));
        if !names.is_empty() {
            let g = vm.alloc(None, Kind::Ordinary);
            for (n, i) in &names {
                let key = vm.heap.key(n);
                let v = groups[*i as usize - 1].clone().map_or(Value::Undefined, Value::Str);
                vm.heap.put(g, key, v, Flags::ALL);
            }
            args.push(Value::Obj(g));
        }
        let r = vm.call(&with, Value::Undefined, &args)?;
        out.extend(vm.to_str(&r)?.units());
    }
    out.extend(s.slice(last, s.len()).units());
    vm.heap.debt += out.len();
    Ok(Value::Str(Str::from_units(&out)))
}

fn search(vm: &mut Vm, c: Call) -> Res {
    let (o, s) = (this_regexp(vm, c)?, vm.arg(c, 0));
    let s = vm.to_str(&s)?;
    let before = vm.get(o, k::LAST_INDEX)?;
    vm.put(o, k::LAST_INDEX, Value::Num(0.0))?;
    let f = run(vm, o, &s)?;
    vm.put(o, k::LAST_INDEX, before)?;
    Ok(f.and_then(|f| f[0]).map_or(Value::Num(-1.0), Value::from))
}

fn split(vm: &mut Vm, c: Call) -> Res {
    let (o, s, limit) = (this_regexp(vm, c)?, vm.arg(c, 0), vm.arg(c, 1));
    let s = vm.to_str(&s)?;
    let limit = if limit.is_undefined() { u32::MAX } else { vm.to_int32(&limit)? as u32 } as usize;
    let Some(r) = regexp(vm, &Value::Obj(o)) else { return Ok(Value::Undefined) };
    let program = r.program.clone();
    let text = s.to_units();
    let mut out = Vec::new();
    let (mut last, mut at) = (0, 0);
    let too_long = |vm: &mut Vm| vm.error(Proto::Error, "Regular expression takes too long");
    if text.is_empty() {
        let hit = program.exec(&text, 0).map_err(|_| too_long(vm))?.is_some();
        let items = if hit || limit == 0 { Vec::new() } else { vec![Value::Str(s)] };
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
            at = start.max(at) + 1;
            if end > last || start < last {
                continue;
            }
            continue;
        }
        out.push(Value::Str(s.slice(last, start)));
        for i in 1..f.len() / 2 {
            out.push(group(&s, &f, i).map_or(Value::Undefined, Value::Str));
        }
        last = end;
        at = if end == start { end + 1 } else { end };
    }
    if out.len() < limit {
        out.push(Value::Str(s.slice(last, s.len())));
    }
    out.truncate(limit);
    Ok(Value::Obj(vm.new_array(out)))
}
