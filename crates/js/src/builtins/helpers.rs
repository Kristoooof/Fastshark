//! What all iterators can do: `map`, `filter`, `zip` and so on.

use crate::heap::Flags;
use crate::jit::Known;
use crate::object::*;
use crate::props::Descriptor;
use crate::realm::{Proto, k};
use crate::value::{Key, Obj, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::Iterator);
    let c = vm.constructor(
        "Iterator",
        0,
        |vm, c| {
            vm.needs_new(c, "Iterator")?;
            if c.new_target == Some(c.callee) {
                return Err(vm.type_error("Abstract class Iterator not directly constructable"));
            }
            vm.new_for(c, Proto::Iterator, Kind::Ordinary).map(Value::Obj)
        },
        Proto::Iterator,
    );
    vm.methods(c, &[("concat", 0, concat), ("from", 1, from), ("zip", 1, zip), ("zipKeyed", 1, zip_keyed)]);
    vm.method_at(p, k::ITERATOR, "[Symbol.iterator]", 0, super::return_this);
    vm.methods(
        p,
        &[
            ("chunks", 1, chunks),
            ("drop", 1, |vm, c| limited(vm, c, Op::Drop)),
            ("every", 1, every),
            ("filter", 1, |vm, c| with_function(vm, c, Op::Filter)),
            ("find", 1, find),
            ("flatMap", 1, |vm, c| with_function(vm, c, Op::FlatMap)),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("map", 1, |vm, c| with_function(vm, c, Op::Map)),
            ("reduce", 1, reduce),
            ("some", 1, some),
            ("take", 1, |vm, c| limited(vm, c, Op::Take)),
            ("toArray", 0, to_array),
            ("windows", 1, windows),
        ],
    );
    // These two are odd, because old pages assign them.
    vm.accessor(
        p,
        k::TO_STRING_TAG,
        "[Symbol.toStringTag]",
        |_, _| Ok(Value::str("Iterator")),
        Some(|vm, c| set_on_others(vm, c, k::TO_STRING_TAG)),
    );
    vm.accessor(
        p,
        k::CONSTRUCTOR,
        "constructor",
        |vm, _| Ok(vm.global_value("Iterator")),
        Some(|vm, c| set_on_others(vm, c, k::CONSTRUCTOR)),
    );

    let p = vm.proto(Proto::IteratorHelper);
    let f = vm.method(p, "next", 0, |vm, c| {
        let h = this_helper(vm, c)?;
        Ok(match advance(vm, h)? {
            Some(v) => vm.step_object(v, false),
            None => vm.step_object(Value::Undefined, true),
        })
    });
    vm.known.insert(f, Known::HelperNext);
    vm.method(p, "return", 0, |vm, c| {
        let h = this_helper(vm, c)?;
        end(vm, h)?;
        Ok(vm.step_object(Value::Undefined, true))
    });
    vm.tag(p, "Iterator Helper");

    let p = vm.proto(Proto::WrappedIterator);
    vm.method(p, "next", 0, |vm, c| {
        let (i, next) = wrapped(vm, c)?;
        vm.call(&next, i, &[])
    });
    vm.method(p, "return", 0, |vm, c| {
        let (i, _) = wrapped(vm, c)?;
        let f = vm.get_v(&i, k::RETURN)?;
        if f.is_nullish() { Ok(vm.step_object(Value::Undefined, true)) } else { vm.call(&f, i, &[]) }
    });
}

fn set_on_others(vm: &mut Vm, c: Call, key: Key) -> Res {
    let (this, v) = (vm.this(c), vm.arg(c, 0));
    let home = vm.proto(Proto::Iterator);
    let Some(o) = this.as_obj().filter(|o| *o != home) else {
        return Err(vm.type_error("Cannot assign to this property of Iterator.prototype"));
    };
    if vm.get_own(o, key)?.is_some() {
        vm.assign(&this, key, v, true)?;
    } else if !vm.define(o, key, &Descriptor::data(v, Flags::ALL))? {
        return Err(vm.type_error("Cannot define this property"));
    }
    Ok(Value::Undefined)
}

fn this_iterator(vm: &mut Vm, c: Call) -> Res {
    match vm.this(c) {
        i @ Value::Obj(_) => Ok(i),
        _ => Err(vm.wrong_this("Method of Iterator")),
    }
}

/// An error that also ends the iterator.
fn give_up<X>(vm: &mut Vm, i: &Value, e: Value) -> Res<X> {
    vm.keep(e.clone());
    let _ = vm.close_iterator(i);
    Err(e)
}

/// The function in the first argument.
fn function(vm: &mut Vm, c: Call, i: &Value) -> Res {
    match vm.callback(c, 0) {
        Ok(f) => Ok(f),
        Err(e) => give_up(vm, i, e),
    }
}

// ---- At once ----

/// Calls `f` with everything until it returns false.
fn each(vm: &mut Vm, i: &Value, mut f: impl FnMut(&mut Vm, Value, usize) -> Res<bool>) -> Res<()> {
    let next = vm.get_v(i, k::NEXT)?;
    let mut n = 0;
    while let Some(v) = vm.iterator_step(i, &next)? {
        match f(vm, v, n) {
            Ok(true) => n += 1,
            Ok(false) => return vm.close_iterator(i),
            Err(e) => return give_up(vm, i, e),
        }
    }
    Ok(())
}

fn to_array(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let a = vm.new_array(Vec::new());
    each(vm, &i, |vm, v, _| {
        if let Kind::Array(items) = vm.heap.kind_mut(a) {
            items.push(v);
        }
        Ok(true)
    })?;
    Ok(Value::Obj(a))
}

fn for_each(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let f = function(vm, c, &i)?;
    each(vm, &i, |vm, v, n| vm.call(&f, Value::Undefined, &[v, Value::from(n)]).map(|_| true))?;
    Ok(Value::Undefined)
}

fn some(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let f = function(vm, c, &i)?;
    let mut hit = false;
    each(vm, &i, |vm, v, n| {
        hit = vm.call(&f, Value::Undefined, &[v, Value::from(n)])?.truthy();
        Ok(!hit)
    })?;
    Ok(Value::Bool(hit))
}

fn every(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let f = function(vm, c, &i)?;
    let mut all = true;
    each(vm, &i, |vm, v, n| {
        all = vm.call(&f, Value::Undefined, &[v, Value::from(n)])?.truthy();
        Ok(all)
    })?;
    Ok(Value::Bool(all))
}

fn find(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let f = function(vm, c, &i)?;
    let mut found = Value::Undefined;
    each(vm, &i, |vm, v, n| {
        if vm.call(&f, Value::Undefined, &[v.clone(), Value::from(n)])?.truthy() {
            found = vm.keep(v);
            return Ok(false);
        }
        Ok(true)
    })?;
    Ok(found)
}

fn reduce(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let f = function(vm, c, &i)?;
    let mut total = (c.argc > 1).then(|| vm.arg(c, 1));
    each(vm, &i, |vm, v, n| {
        total = Some(match total.take() {
            Some(t) => vm.call(&f, Value::Undefined, &[t, v, Value::from(n)])?,
            None => v,
        });
        Ok(true)
    })?;
    total.ok_or_else(|| vm.type_error("Reduce of a done iterator with no initial value"))
}

fn includes(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let (want, skip) = (vm.arg(c, 0), vm.arg(c, 1));
    let skip = match skip {
        Value::Undefined => 0.0,
        Value::Num(n) if n.is_infinite() || n.fract() == 0.0 => n,
        _ => {
            let e = vm.type_error("the number of elements to skip must be a whole number");
            return give_up(vm, &i, e);
        }
    };
    if skip < 0.0 || skip.is_finite() && skip > 9_007_199_254_740_991.0 {
        let e = vm.range_error("invalid number of elements to skip");
        return give_up(vm, &i, e);
    }
    let mut hit = false;
    each(vm, &i, |_, v, n| {
        hit = n as f64 >= skip && v.same_value_zero(&want);
        Ok(!hit)
    })?;
    Ok(Value::Bool(hit))
}

// ---- One after the other ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Map,
    Filter,
    Take,
    Drop,
    FlatMap,
    Chunks,
    /// Only full ones.
    Windows,
    /// A single shorter one if there is nothing else.
    AnyWindows,
    Concat,
    Zip,
}

const OPS: [Op; 10] = [
    Op::Map,
    Op::Filter,
    Op::Take,
    Op::Drop,
    Op::FlatMap,
    Op::Chunks,
    Op::Windows,
    Op::AnyWindows,
    Op::Concat,
    Op::Zip,
];

/// Places in the slots of a helper.
const OP: usize = 0;
const STATE: usize = 1;
/// The iterator and its `next`; for several ones, a list with both of each.
const ITER: usize = 2;
const NEXT: usize = 3;
/// The function, the limit, or for `zip` the names of the properties.
const WHAT: usize = 4;
const COUNT: usize = 5;
/// A second iterator, a list that is not full yet, or for `zip` the mode.
const INNER: usize = 6;
/// Its `next`, or for `zip` what stands for missing values.
const INNER_NEXT: usize = 7;

const FRESH: f64 = 0.0;
const STOPPED: f64 = 1.0;
const RUNNING: f64 = 2.0;
const ENDED: f64 = 3.0;

fn make(vm: &mut Vm, op: Op, iter: Value, next: Value, what: Value) -> Value {
    let number = OPS.iter().position(|o| *o == op).unwrap_or(0);
    let (zero, none) = (Value::Num(0.0), Value::Undefined);
    let slots = vec![Value::from(number), zero.clone(), iter, next, what, zero, none.clone(), none];
    Value::Obj(vm.new_object(Proto::IteratorHelper, Kind::Slots(Tag::Helper, slots)))
}

fn this_helper(vm: &mut Vm, c: Call) -> Res<Obj> {
    match vm.this(c) {
        Value::Obj(o) if matches!(vm.heap.kind(o), Kind::Slots(Tag::Helper, _)) => Ok(o),
        _ => Err(vm.wrong_this("Method of Iterator Helper")),
    }
}

fn slot(vm: &Vm, h: Obj, i: usize) -> Value {
    if let Kind::Slots(_, s) = vm.heap.kind(h) { s[i].clone() } else { Value::Undefined }
}

fn put(vm: &mut Vm, h: Obj, i: usize, v: Value) {
    if let Kind::Slots(_, s) = vm.heap.kind_mut(h) {
        s[i] = v;
    }
}

fn number(vm: &Vm, h: Obj, i: usize) -> f64 {
    if let Value::Num(n) = slot(vm, h, i) { n } else { 0.0 }
}

fn with_function(vm: &mut Vm, c: Call, op: Op) -> Res {
    let i = this_iterator(vm, c)?;
    let f = function(vm, c, &i)?;
    let next = vm.get_v(&i, k::NEXT)?;
    Ok(make(vm, op, i, next, f))
}

fn limited(vm: &mut Vm, c: Call, op: Op) -> Res {
    let i = this_iterator(vm, c)?;
    let n = vm.arg(c, 0);
    let n = match vm.to_number(&n) {
        Ok(n) if n.trunc() >= 0.0 && (n.is_infinite() || n <= 9_007_199_254_740_991.0) => n.trunc() + 0.0,
        Ok(_) => {
            let e = vm.range_error("the limit must be a positive number");
            return give_up(vm, &i, e);
        }
        Err(e) => return give_up(vm, &i, e),
    };
    let next = vm.get_v(&i, k::NEXT)?;
    Ok(make(vm, op, i, next, Value::Num(n)))
}

fn size_argument(vm: &mut Vm, c: Call, i: &Value) -> Res {
    let e = match vm.arg(c, 0) {
        Value::Num(n) if n.fract() == 0.0 => {
            if (1.0..=4_294_967_295.0).contains(&n) {
                return Ok(Value::Num(n));
            }
            vm.range_error("invalid size")
        }
        _ => vm.type_error("the size must be a whole number"),
    };
    give_up(vm, i, e)
}

fn chunks(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let n = size_argument(vm, c, &i)?;
    let next = vm.get_v(&i, k::NEXT)?;
    Ok(make(vm, Op::Chunks, i, next, n))
}

fn windows(vm: &mut Vm, c: Call) -> Res {
    let i = this_iterator(vm, c)?;
    let n = size_argument(vm, c, &i)?;
    let op = match vm.arg(c, 1) {
        Value::Undefined => Op::Windows,
        Value::Str(s) if s.is("only-full") => Op::Windows,
        Value::Str(s) if s.is("allow-partial") => Op::AnyWindows,
        _ => {
            let e = vm.type_error("undersized must be \"only-full\" or \"allow-partial\"");
            return give_up(vm, &i, e);
        }
    };
    let next = vm.get_v(&i, k::NEXT)?;
    Ok(make(vm, op, i, next, n))
}

/// The next value of a helper.
pub fn advance(vm: &mut Vm, h: Obj) -> Res<Option<Value>> {
    let state = number(vm, h, STATE);
    if state == RUNNING {
        return Err(vm.type_error("the iterator is already running"));
    }
    if state == ENDED {
        return Ok(None);
    }
    put(vm, h, STATE, Value::Num(RUNNING));
    vm.breathe()?;
    let r = vm.scoped(&[Value::Obj(h)], |vm| step(vm, h));
    if let Ok(Some(v)) | Err(v) = &r {
        vm.keep(v.clone());
    }
    put(vm, h, STATE, Value::Num(if matches!(r, Ok(Some(_))) { STOPPED } else { ENDED }));
    r
}

fn step(vm: &mut Vm, h: Obj) -> Res<Option<Value>> {
    let op = OPS[number(vm, h, OP) as usize];
    match op {
        Op::Concat => return step_concat(vm, h),
        Op::Zip => return step_zip(vm, h),
        _ => {}
    }
    let (i, next, what) = (slot(vm, h, ITER), slot(vm, h, NEXT), slot(vm, h, WHAT));
    let limit = if let Value::Num(n) = what { n } else { 0.0 };
    loop {
        if op == Op::FlatMap {
            let (inner, inner_next) = (slot(vm, h, INNER), slot(vm, h, INNER_NEXT));
            if !inner.is_undefined() {
                match vm.iterator_step(&inner, &inner_next) {
                    Ok(Some(v)) => return Ok(Some(v)),
                    Ok(None) => put(vm, h, INNER, Value::Undefined),
                    Err(e) => return give_up(vm, &i, e),
                }
            }
        }
        let count = number(vm, h, COUNT);
        if op == Op::Take && count >= limit {
            vm.close_iterator(&i)?;
            return Ok(None);
        }
        // Set before anything can fail.
        put(vm, h, COUNT, Value::Num(count + 1.0));
        if op == Op::Drop && count < limit {
            if vm.iterator_skip(&i, &next)? {
                continue;
            }
            return Ok(None);
        }
        let Some(v) = vm.iterator_step(&i, &next)? else {
            let Value::Obj(list) = slot(vm, h, INNER) else { return Ok(None) };
            let n = vm.array_items(&Value::Obj(list)).len();
            let last = op == Op::Chunks && n > 0 || op == Op::AnyWindows && n > 0 && (n as f64) < limit;
            put(vm, h, INNER, Value::Undefined);
            // Nothing has to be closed any more.
            put(vm, h, ITER, Value::Undefined);
            put(vm, h, OP, Value::from(OPS.iter().position(|o| *o == Op::Concat).unwrap_or(0)));
            let empty = vm.new_array(Vec::new());
            put(vm, h, WHAT, Value::Obj(empty));
            return Ok(last.then_some(Value::Obj(list)));
        };
        let call = |vm: &mut Vm, v: Value| match vm.call(&what, Value::Undefined, &[v, Value::Num(count)]) {
            Ok(r) => Ok(r),
            Err(e) => give_up(vm, &i, e),
        };
        match op {
            Op::Map => return call(vm, v).map(Some),
            Op::Filter => {
                if call(vm, v.clone())?.truthy() {
                    return Ok(Some(v));
                }
            }
            Op::FlatMap => {
                let r = call(vm, v)?;
                match flattenable(vm, &r, false) {
                    Ok((inner, inner_next)) => {
                        put(vm, h, INNER, inner);
                        put(vm, h, INNER_NEXT, inner_next);
                    }
                    Err(e) => return give_up(vm, &i, e),
                }
            }
            Op::Chunks | Op::Windows | Op::AnyWindows => {
                let mut all = vm.array_items(&slot(vm, h, INNER));
                if op != Op::Chunks && all.len() as f64 >= limit {
                    all.remove(0);
                }
                all.push(v);
                let full = all.len() as f64 >= limit;
                // The list that is given away belongs to somebody else.
                let list = vm.new_array(all.clone());
                if !full {
                    put(vm, h, INNER, Value::Obj(list));
                    continue;
                }
                let kept = if op == Op::Chunks { Value::Undefined } else { Value::Obj(vm.new_array(all)) };
                put(vm, h, INNER, kept);
                return Ok(Some(Value::Obj(list)));
            }
            _ => return Ok(Some(v)),
        }
    }
}

/// `return()` of a helper.
fn end(vm: &mut Vm, h: Obj) -> Res<()> {
    let state = number(vm, h, STATE);
    if state == RUNNING {
        return Err(vm.type_error("the iterator is already running"));
    }
    if state == ENDED {
        return Ok(());
    }
    let op = OPS[number(vm, h, OP) as usize];
    let (i, inner) = (slot(vm, h, ITER), slot(vm, h, INNER));
    // Before the first value it has ended already when the others hear of it.
    put(vm, h, STATE, Value::Num(if state == FRESH { ENDED } else { RUNNING }));
    let r = match op {
        Op::Zip => {
            let open = open_pairs(vm, &i);
            close_all(vm, open, None)
        }
        Op::Concat => {
            if inner.is_undefined() {
                Ok(())
            } else {
                vm.close_iterator(&inner)
            }
        }
        Op::FlatMap if !inner.is_undefined() => match vm.close_iterator(&inner) {
            Ok(()) => vm.close_iterator(&i),
            Err(e) => give_up(vm, &i, e),
        },
        _ => vm.close_iterator(&i),
    };
    put(vm, h, STATE, Value::Num(ENDED));
    r
}

// ---- Making iterators ----

/// An iterator from something that is one or can give one.
fn flattenable(vm: &mut Vm, v: &Value, texts: bool) -> Res<(Value, Value)> {
    if !matches!(v, Value::Obj(_)) && !(texts && matches!(v, Value::Str(_))) {
        let what = vm.display(v);
        return Err(vm.type_error(&format!("{what} is not an object")));
    }
    let f = vm.get_v(v, k::ITERATOR)?;
    let i = if f.is_nullish() { v.clone() } else { vm.call(&f, v.clone(), &[])? };
    if !matches!(i, Value::Obj(_)) {
        return Err(vm.type_error("Result of the Symbol.iterator method is not an object"));
    }
    let next = vm.get_v(&i, k::NEXT)?;
    Ok((i, next))
}

fn from(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let (i, next) = flattenable(vm, &v, true)?;
    let home = vm.proto(Proto::Iterator);
    let mut at = i.as_obj();
    while let Some(o) = at {
        at = vm.get_proto(o)?;
        if at == Some(home) {
            return Ok(i);
        }
    }
    Ok(Value::Obj(vm.new_object(Proto::WrappedIterator, Kind::Slots(Tag::Wrapped, vec![i, next]))))
}

fn wrapped(vm: &mut Vm, c: Call) -> Res<(Value, Value)> {
    if let Value::Obj(o) = vm.this(c)
        && let Kind::Slots(Tag::Wrapped, s) = vm.heap.kind(o)
    {
        return Ok((s[0].clone(), s[1].clone()));
    }
    Err(vm.wrong_this("Method of a wrapped iterator"))
}

fn concat(vm: &mut Vm, c: Call) -> Res {
    let mut all = Vec::new();
    for v in vm.args(c).to_vec() {
        if !matches!(v, Value::Obj(_)) {
            return Err(vm.type_error("Iterator.concat needs iterable objects"));
        }
        let f = vm.get_v(&v, k::ITERATOR)?;
        if !vm.is_callable(&f) {
            return Err(vm.type_error("the object is not iterable"));
        }
        all.extend([v, vm.keep(f)]);
    }
    let list = vm.new_array(all);
    Ok(make(vm, Op::Concat, Value::Undefined, Value::Undefined, Value::Obj(list)))
}

fn step_concat(vm: &mut Vm, h: Obj) -> Res<Option<Value>> {
    loop {
        let (inner, inner_next) = (slot(vm, h, INNER), slot(vm, h, INNER_NEXT));
        if !inner.is_undefined() {
            if let Some(v) = vm.iterator_step(&inner, &inner_next)? {
                return Ok(Some(v));
            }
            put(vm, h, INNER, Value::Undefined);
        }
        let at = number(vm, h, COUNT) as usize;
        let all = vm.array_items(&slot(vm, h, WHAT));
        let (Some(v), Some(f)) = (all.get(at), all.get(at + 1)) else { return Ok(None) };
        put(vm, h, COUNT, Value::from(at + 2));
        let i = vm.call(f, v.clone(), &[])?;
        if !matches!(i, Value::Obj(_)) {
            return Err(vm.type_error("Result of the Symbol.iterator method is not an object"));
        }
        let next = vm.get_v(&i, k::NEXT)?;
        put(vm, h, INNER, i);
        put(vm, h, INNER_NEXT, next);
    }
}

// ---- Several at once ----

/// The iterators in a list of pairs that have not ended.
fn open_pairs(vm: &Vm, list: &Value) -> Vec<Value> {
    vm.array_items(list).chunks(2).map(|p| p[0].clone()).filter(|i| !i.is_undefined()).collect()
}

/// Closes them, the last one first. The first error counts.
fn close_all(vm: &mut Vm, open: Vec<Value>, mut failed: Option<Value>) -> Res<()> {
    for i in open.into_iter().rev() {
        if let Err(e) = vm.close_iterator(&i)
            && failed.is_none()
        {
            failed = Some(vm.keep(e));
        }
    }
    failed.map_or(Ok(()), Err)
}

/// The iterators collected so far, which an error closes.
struct Several {
    pairs: Vec<Value>,
}

impl Several {
    fn check<X>(&self, vm: &mut Vm, more: Option<&Value>, r: Res<X>) -> Res<X> {
        r.map_err(|e| {
            vm.keep(e.clone());
            let open = more.into_iter().chain(self.pairs.iter().step_by(2)).cloned().collect();
            close_all(vm, open, Some(e)).err().unwrap_or_default()
        })
    }

    fn add(&mut self, vm: &mut Vm, v: &Value, more: Option<&Value>) -> Res<()> {
        let r = flattenable(vm, v, false);
        let (i, next) = self.check(vm, more, r)?;
        self.pairs.extend([vm.keep(i), vm.keep(next)]);
        Ok(())
    }
}

/// Mode (0: shortest, 1: longest, 2: strict) and padding.
fn zip_options(vm: &mut Vm, c: Call) -> Res<(f64, Value)> {
    let options = vm.arg(c, 1);
    if options.is_undefined() {
        return Ok((0.0, Value::Undefined));
    }
    let Value::Obj(o) = options else { return Err(vm.type_error("the options must be an object")) };
    let key = vm.heap.key("mode");
    let mode = match vm.get(o, key)? {
        Value::Undefined => 0.0,
        Value::Str(s) if s.is("shortest") => 0.0,
        Value::Str(s) if s.is("longest") => 1.0,
        Value::Str(s) if s.is("strict") => 2.0,
        _ => return Err(vm.type_error("the mode must be \"shortest\", \"longest\" or \"strict\"")),
    };
    let mut padding = Value::Undefined;
    if mode == 1.0 {
        let key = vm.heap.key("padding");
        padding = vm.get(o, key)?;
        if !padding.is_undefined() && !matches!(padding, Value::Obj(_)) {
            return Err(vm.type_error("the padding must be an object"));
        }
    }
    Ok((mode, padding))
}

fn make_zip(vm: &mut Vm, all: Several, mode: f64, padding: Vec<Value>, keys: Option<Vec<Value>>) -> Value {
    let names = keys.map_or(Value::Undefined, |k| Value::Obj(vm.new_array(k)));
    let pairs = Value::Obj(vm.new_array(all.pairs));
    let padding = Value::Obj(vm.new_array(padding));
    let h = make(vm, Op::Zip, pairs, Value::Undefined, names);
    if let Value::Obj(h) = h {
        put(vm, h, INNER, Value::Num(mode));
        put(vm, h, INNER_NEXT, padding);
    }
    h
}

fn zip(vm: &mut Vm, c: Call) -> Res {
    let source = vm.arg(c, 0);
    if !matches!(source, Value::Obj(_)) {
        return Err(vm.type_error("Iterator.zip needs an iterable object"));
    }
    let (mode, fill) = zip_options(vm, c)?;
    let mut all = Several { pairs: Vec::new() };
    let (list, next) = vm.get_iterator(&source, false)?;
    loop {
        let r = vm.iterator_step(&list, &next);
        let Some(v) = all.check(vm, None, r)? else { break };
        all.add(vm, &v, Some(&list))?;
    }
    let n = all.pairs.len() / 2;
    let mut padding = Vec::new();
    if mode == 1.0 && !fill.is_undefined() {
        let r = vm.get_iterator(&fill, false);
        let (i, next) = all.check(vm, None, r)?;
        let mut open = true;
        while open && padding.len() < n {
            let r = vm.iterator_step(&i, &next);
            match all.check(vm, None, r)? {
                Some(v) => padding.push(vm.keep(v)),
                None => open = false,
            }
        }
        if open {
            let r = vm.close_iterator(&i);
            all.check(vm, None, r)?;
        }
    }
    padding.resize(n, Value::Undefined);
    Ok(make_zip(vm, all, mode, padding, None))
}

fn zip_keyed(vm: &mut Vm, c: Call) -> Res {
    let Value::Obj(source) = vm.arg(c, 0) else {
        return Err(vm.type_error("Iterator.zipKeyed needs an object with iterables"));
    };
    let (mode, fill) = zip_options(vm, c)?;
    let mut all = Several { pairs: Vec::new() };
    let (mut keys, mut names) = (Vec::new(), Vec::new());
    for key in vm.own_keys(source)? {
        let r = vm.get_own(source, key);
        if !all.check(vm, None, r)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE)) {
            continue;
        }
        let r = vm.get(source, key);
        let v = all.check(vm, None, r)?;
        if v.is_undefined() {
            continue;
        }
        all.add(vm, &v, None)?;
        keys.push(key);
        names.push(vm.key_value(key));
    }
    let mut padding = vec![Value::Undefined; keys.len()];
    if let Value::Obj(fill) = fill {
        for (key, p) in keys.iter().zip(&mut padding) {
            let r = vm.get(fill, *key);
            *p = all.check(vm, None, r)?;
            vm.keep(p.clone());
        }
    }
    Ok(make_zip(vm, all, mode, padding, Some(names)))
}

fn step_zip(vm: &mut Vm, h: Obj) -> Res<Option<Value>> {
    let Value::Obj(list) = slot(vm, h, ITER) else { return Ok(None) };
    let (mode, padding) = (number(vm, h, INNER), vm.array_items(&slot(vm, h, INNER_NEXT)));
    let n = padding.len();
    let pair = |vm: &Vm, i: usize| {
        let all = vm.array_items(&Value::Obj(list));
        (all[2 * i].clone(), all[2 * i + 1].clone())
    };
    let gone = |vm: &mut Vm, i: usize| {
        if let Kind::Array(items) = vm.heap.kind_mut(list) {
            items[2 * i] = Value::Undefined;
        }
    };
    if n == 0 {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(n);
    for (i, pad) in padding.iter().enumerate() {
        let (iter, next) = pair(vm, i);
        if iter.is_undefined() {
            out.push(pad.clone());
            continue;
        }
        match vm.iterator_step(&iter, &next) {
            Ok(Some(v)) => out.push(vm.keep(v)),
            Err(e) => {
                gone(vm, i);
                vm.keep(e.clone());
                let open = open_pairs(vm, &Value::Obj(list));
                return close_all(vm, open, Some(e)).map(|()| None);
            }
            Ok(None) => {
                gone(vm, i);
                if mode == 1.0 {
                    if open_pairs(vm, &Value::Obj(list)).is_empty() {
                        return Ok(None);
                    }
                    out.push(pad.clone());
                    continue;
                }
                let mut failed = None;
                if mode == 2.0 {
                    failed = strict_end(vm, i, n, &pair, &gone);
                    if failed.is_none() {
                        return Ok(None);
                    }
                }
                let open = open_pairs(vm, &Value::Obj(list));
                return close_all(vm, open, failed).map(|()| None);
            }
        }
    }
    let Value::Obj(names) = slot(vm, h, WHAT) else { return Ok(Some(Value::Obj(vm.new_array(out)))) };
    let o = vm.alloc(None, Kind::Ordinary);
    for (name, v) in vm.array_items(&Value::Obj(names)).iter().zip(out) {
        let key = vm.to_key(name)?;
        vm.define(o, key, &Descriptor::data(v, Flags::ALL))?;
    }
    Ok(Some(Value::Obj(o)))
}

/// One iterator has ended: all others have to as well.
fn strict_end(
    vm: &mut Vm,
    at: usize,
    n: usize,
    pair: &impl Fn(&Vm, usize) -> (Value, Value),
    gone: &impl Fn(&mut Vm, usize),
) -> Option<Value> {
    if at == 0 {
        for i in 1..n {
            let (iter, next) = pair(vm, i);
            let step = vm.call(&next, iter, &[]).and_then(|r| {
                if !matches!(r, Value::Obj(_)) {
                    return Err(vm.type_error("Iterator result is not an object"));
                }
                Ok(vm.get_v(&r, k::DONE)?.truthy())
            });
            match step {
                Ok(true) => gone(vm, i),
                Ok(false) => return Some(vm.type_error("the iterators have different lengths")),
                Err(e) => {
                    gone(vm, i);
                    return Some(vm.keep(e));
                }
            }
        }
        return None;
    }
    Some(vm.type_error("the iterators have different lengths"))
}
