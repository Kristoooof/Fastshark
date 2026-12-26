//! Loops over things: iterators, `for … in`, and delegating generators.

use crate::heap::NO_SHAPE;
use crate::jit::Known;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Value};
use crate::vm::{Call, Stop, Vm};

/// Where the functions for loops over lists are, as long as they are the usual
/// ones.
#[derive(Clone, Copy, Default)]
pub struct Plain {
    /// `Heap::generation` then, never 0.
    generation: u32,
    epoch: u32,
    values: usize,
    next: usize,
    root: u32,
}

impl Vm {
    /// The iterator of a value and its `next` function.
    pub fn get_iterator(&mut self, v: &Value, is_async: bool) -> Res<(Value, Value)> {
        if let (Value::Obj(o), false) = (v, is_async)
            && matches!(self.heap.kind(*o), Kind::Array(_))
            && let Some(next) = self.plain_lists(*o)
        {
            return Ok((self.new_iterator(*o, IterKind::ArrayValues), next));
        }
        let mut f = Value::Undefined;
        if is_async && !v.is_nullish() {
            f = self.get_v(v, k::ASYNC_ITERATOR)?;
        }
        let from_sync = is_async && f.is_nullish();
        if f.is_nullish() {
            f = if v.is_nullish() { Value::Undefined } else { self.get_v(v, k::ITERATOR)? };
        }
        if !self.is_callable(&f) {
            let what = self.display(v);
            return Err(self.type_error(&format!("{what} is not iterable")));
        }
        let i = self.call(&f, v.clone(), &[])?;
        if !matches!(i, Value::Obj(_)) {
            return Err(self.type_error("Result of the Symbol.iterator method is not an object"));
        }
        let mut next = self.get_v(&i, k::NEXT)?;
        if next.is_undefined() {
            // That would mean that the iterator has ended.
            next = Value::Null;
        }
        if from_sync {
            return Ok(self.wait_for_values(i, next));
        }
        Ok((i, next))
    }

    /// Calls a `Symbol.iterator` that is known already.
    pub(crate) fn iterator_from(&mut self, v: &Value, f: &Value) -> Res {
        if !self.is_callable(f) {
            return Err(self.type_error("Symbol.iterator is not a function"));
        }
        match self.call(f, v.clone(), &[])? {
            i @ Value::Obj(_) => Ok(i),
            _ => Err(self.type_error("Result of the Symbol.iterator method is not an object")),
        }
    }

    /// What a loop over this list would give, if that is known already.
    pub(crate) fn plain_items(&mut self, list: Obj) -> Option<Vec<Value>> {
        if !matches!(self.heap.kind(list), Kind::Array(_)) {
            return None;
        }
        self.plain_lists(list)?;
        Some(self.array_items(&Value::Obj(list)))
    }

    /// Puts the first `n` elements of the list on top in its place, the first
    /// one last. Not if somebody might notice that.
    pub(crate) fn take_items(&mut self, n: usize) -> bool {
        let Some(Value::Obj(list)) = self.stack.last() else { return false };
        let list = *list;
        if !self.is_plain_list(list) {
            return false;
        }
        let Kind::Array(items) = self.heap.kind(list) else { return false };
        if items.iter().take(n).any(Value::is_empty) {
            return false;
        }
        self.stack.pop();
        self.stack.reserve(n);
        let Kind::Array(items) = self.heap.kind(list) else { return false };
        for i in (0..n).rev() {
            self.stack.push(items.get(i).cloned().unwrap_or_default());
        }
        true
    }

    /// Whether looping over a new list gives what is in it.
    pub(crate) fn lists_are_plain(&mut self) -> bool {
        self.plain_next().is_some()
    }

    /// The usual `next`, if nobody has changed how lists are looped over and
    /// this one has no properties of its own.
    fn plain_lists(&mut self, list: Obj) -> Option<Value> {
        let next = self.plain_next()?;
        (self.heap.get(list).shape == self.plain.root).then_some(next)
    }

    fn plain_next(&mut self) -> Option<Value> {
        let (lists, steps) = (self.proto(Proto::Array), self.proto(Proto::ArrayIterator));
        let next = Value::Obj(self.array_next?);
        let known = self.plain;
        if known.epoch != self.heap.epoch || known.generation != self.heap.generation {
            let own = |vm: &Vm, o: Obj, key| {
                let shape = vm.heap.get(o).shape;
                (shape != NO_SHAPE).then(|| vm.heap.slot_in_shape(shape, key)).flatten().map(|s| s.0)
            };
            let mut at = Some(steps);
            while let Some(o) = at {
                if self.heap.get(o).shape == NO_SHAPE || own(self, o, k::RETURN).is_some() {
                    return None;
                }
                at = self.heap.proto(o);
            }
            let (values, next_slot) = (own(self, lists, k::ITERATOR)?, own(self, steps, k::NEXT)?);
            let root = self.heap.root_shape(Some(lists));
            self.plain =
                Plain { generation: self.heap.generation, epoch: self.heap.epoch, values, next: next_slot, root };
        }
        let known = self.plain;
        let is_plain = matches!(self.heap.get(lists).slots[known.values], Value::Obj(f) if Some(f) == self.array_values)
            && self.heap.get(steps).slots[known.next].strict_eq(&next);
        is_plain.then_some(next)
    }

    /// `for await` over an ordinary iterator waits for every value.
    pub(crate) fn wait_for_values(&mut self, i: Value, next: Value) -> (Value, Value) {
        let o = self.plain_object();
        let data = vec![i, next];
        let next = self.native_with("next", 1, |vm, c| wrapped_step(vm, c, 0), data.clone());
        for (key, name, f) in [
            (k::RETURN, "return", (|vm, c| wrapped_step(vm, c, 2)) as Native),
            (k::THROW, "throw", |vm, c| wrapped_step(vm, c, 1)),
        ] {
            let f = self.native_with(name, 1, f, data.clone());
            self.define_hidden(o, key, Value::Obj(f));
        }
        (Value::Obj(o), Value::Obj(next))
    }

    /// Shortcut for arrays: the outer `None` means there is none.
    pub(crate) fn array_step(&mut self, n: usize) -> Option<Option<Value>> {
        if let (Value::Obj(o), Value::Num(at)) = (&self.stack[n - 2], &self.stack[n - 1]) {
            let at = *at;
            let Kind::Array(items) = self.heap.kind(*o) else { return None };
            return match items.get(at as usize) {
                Some(Value::Empty) => None,
                Some(v) => {
                    let v = v.clone();
                    self.stack[n - 1] = Value::Num(at + 1.0);
                    Some(Some(v))
                }
                None => Some(None),
            };
        }
        let (Value::Obj(i), Value::Obj(next)) = (&self.stack[n - 2], &self.stack[n - 1]) else { return None };
        if Some(*next) != self.array_next {
            return None;
        }
        self.quick_step(*i)
    }

    fn quick_step(&mut self, i: Obj) -> Option<Option<Value>> {
        let Kind::Iter(it) = self.heap.kind(i) else { return None };
        let (Some(o), at, IterKind::ArrayValues) = (it.object, it.next, it.kind) else { return None };
        let Kind::Array(items) = self.heap.kind(o) else { return None };
        let v = match items.get(at) {
            Some(Value::Empty) => return None,
            Some(v) => Some(v.clone()),
            None if self.heap.get(o).shape != crate::heap::NO_SHAPE => None,
            None => return None,
        };
        if let Kind::Iter(it) = self.heap.kind_mut(i) {
            it.next += 1;
            if v.is_none() {
                it.object = None;
            }
        }
        Some(v)
    }

    /// The next value for an iterator and `next` on the stack, below `n`.
    pub(crate) fn pair_step(&mut self, n: usize) -> Res<Option<Value>> {
        let (i, next) = (self.stack[n - 2].clone(), self.stack[n - 1].clone());
        if let (Value::Obj(o), Value::Num(at)) = (&i, &next) {
            if *at as usize >= self.length(*o)? {
                return Ok(None);
            }
            let v = self.get_index(*o, *at as usize)?;
            self.stack[n - 1] = Value::Num(at + 1.0);
            return Ok(Some(v));
        }
        self.iterator_step(&i, &next)
    }

    /// Closes what `Op::Iterate` has left on the stack.
    pub(crate) fn close_pair(&mut self, i: &Value, next: &Value) -> Res<()> {
        if let (Value::Obj(o), Value::Num(at)) = (i, next) {
            if self.is_plain_list(*o) {
                return Ok(());
            }
            let i = self.new_iterator(*o, IterKind::ArrayValues);
            if let Value::Obj(i) = i
                && let Kind::Iter(it) = self.heap.kind_mut(i)
            {
                it.next = *at as usize;
            }
            return self.close_iterator(&i);
        }
        self.close_iterator(i)
    }

    pub(crate) fn is_plain_list(&mut self, o: Obj) -> bool {
        matches!(self.heap.kind(o), Kind::Array(_)) && self.plain_lists(o).is_some()
    }

    /// The next value, or `None` at the end.
    pub fn iterator_step(&mut self, i: &Value, next: &Value) -> Res<Option<Value>> {
        if let (Value::Obj(i), Value::Obj(n)) = (i, next)
            && Some(*n) == self.array_next
            && let Some(v) = self.quick_step(*i)
        {
            return Ok(v.map(|v| self.keep(v)));
        }
        if let (Value::Obj(i), Value::Obj(n)) = (i, next) {
            // Nobody sees the object with the result, so it is not made.
            match (self.known.get(n), self.heap.kind(*i)) {
                (Some(Known::IterNext), Kind::Iter(_)) => {
                    let v = self.iter_next(*i)?;
                    return Ok(v.map(|v| self.keep(v)));
                }
                (Some(Known::MatchNext), Kind::Slots(Tag::Matches, _)) => {
                    self.breathe()?;
                    return crate::builtins::regexp::advance(self, *i);
                }
                (Some(Known::HelperNext), Kind::Slots(Tag::Helper, _)) => {
                    return crate::builtins::helpers::advance(self, *i);
                }
                (Some(Known::GeneratorNext), Kind::Generator(g)) if g.frame.is_some() => {
                    self.breathe()?;
                    let v = self.resume(*i, 0, Value::Undefined)?;
                    if self.stopped == Stop::Result {
                        let done = self.get_v(&v, k::DONE)?.truthy();
                        return if done { Ok(None) } else { self.get_v(&v, k::VALUE).map(Some) };
                    }
                    return Ok((self.stopped == Stop::Yield).then_some(v));
                }
                _ => {}
            }
        }
        let r = self.call(next, i.clone(), &[])?;
        self.read_step(&r)
    }

    /// Reads `{value, done}`.
    pub fn read_step(&mut self, r: &Value) -> Res<Option<Value>> {
        if !matches!(r, Value::Obj(_)) {
            let what = self.display(r);
            return Err(self.type_error(&format!("Iterator result {what} is not an object")));
        }
        if self.get_v(r, k::DONE)?.truthy() { Ok(None) } else { self.get_v(r, k::VALUE).map(Some) }
    }

    /// A step whose value does not matter. False at the end.
    pub fn iterator_skip(&mut self, i: &Value, next: &Value) -> Res<bool> {
        if let Value::Obj(n) = next
            && self.known.contains_key(n)
        {
            return Ok(self.iterator_step(i, next)?.is_some());
        }
        let r = self.call(next, i.clone(), &[])?;
        if !matches!(r, Value::Obj(_)) {
            return Err(self.type_error("Iterator result is not an object"));
        }
        Ok(!self.get_v(&r, k::DONE)?.truthy())
    }

    pub fn close_iterator(&mut self, i: &Value) -> Res<()> {
        // Nothing has a `return` there, see `plain_lists`.
        if let Value::Obj(o) = i
            && matches!(self.heap.kind(*o), Kind::Iter(_))
            && self.plain.generation == self.heap.generation
            && self.plain.epoch == self.heap.epoch
            && self.heap.get(*o).slots.is_empty()
            && self.heap.proto(*o) == Some(self.proto(Proto::ArrayIterator))
        {
            return Ok(());
        }
        let f = self.get_v(i, k::RETURN)?;
        if f.is_nullish() {
            return Ok(());
        }
        let r = self.call(&f, i.clone(), &[])?;
        if matches!(r, Value::Obj(_)) {
            Ok(())
        } else {
            Err(self.type_error("iterator.return() did not return an object"))
        }
    }

    /// Calls `f` for every value until it returns false.
    pub fn iterate(&mut self, v: &Value, mut f: impl FnMut(&mut Vm, Value) -> Res<bool>) -> Res<()> {
        let (i, next) = self.get_iterator(v, false)?;
        while let Some(v) = self.iterator_step(&i, &next)? {
            match f(self, v) {
                Ok(true) => {}
                Ok(false) => return self.close_iterator(&i),
                Err(e) => {
                    let _ = self.close_iterator(&i);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn collect_items(&mut self, v: &Value) -> Res<Vec<Value>> {
        // The list has to be known to the collector.
        let a = self.new_array(Vec::new());
        self.iterate(v, |vm, v| {
            if let Kind::Array(items) = vm.heap.kind_mut(a) {
                items.push(v);
            }
            vm.heap.debt += 40;
            vm.breathe()?;
            Ok(true)
        })?;
        Ok(self.array_items(&Value::Obj(a)))
    }

    pub fn new_iterator(&mut self, object: Obj, kind: IterKind) -> Value {
        let p = match kind {
            IterKind::ArrayKeys | IterKind::ArrayValues | IterKind::ArrayEntries => Proto::ArrayIterator,
            IterKind::MapKeys | IterKind::MapValues | IterKind::MapEntries => Proto::MapIterator,
            IterKind::SetValues | IterKind::SetEntries => Proto::SetIterator,
            IterKind::String => Proto::StringIterator,
        };
        Value::Obj(self.new_object(p, Kind::Iter(Box::new(Iter { object: Some(object), next: 0, kind }))))
    }

    /// `next()` of the built-in iterators.
    pub fn iter_next(&mut self, i: Obj) -> Res<Option<Value>> {
        let Kind::Iter(it) = self.heap.kind(i) else { return Err(self.type_error("not an iterator")) };
        let (Some(o), at, kind) = (it.object, it.next, it.kind) else { return Ok(None) };
        let mut next = at + 1;
        let v = match kind {
            IterKind::ArrayKeys | IterKind::ArrayValues | IterKind::ArrayEntries => {
                let n = if let Kind::Typed(_) = self.heap.kind(o) {
                    let Some(v) = self.view(o) else {
                        return Err(self.type_error("the buffer of the typed array is detached or too short"));
                    };
                    v.len
                } else {
                    self.length(o)?
                };
                if at >= n {
                    None
                } else {
                    Some(match kind {
                        IterKind::ArrayKeys => Value::from(at),
                        IterKind::ArrayValues => self.get_index(o, at)?,
                        _ => {
                            let v = self.get_index(o, at)?;
                            Value::Obj(self.new_array(vec![Value::from(at), v]))
                        }
                    })
                }
            }
            IterKind::String => match self.heap.kind(o) {
                Kind::Primitive(Value::Str(s)) if at < s.len() => {
                    let n = s.code_point(at).1;
                    next = at + n;
                    Some(Value::Str(s.slice(at, next)))
                }
                _ => None,
            },
            _ => {
                let (Kind::Map(t) | Kind::Set(t)) = self.heap.kind(o) else { return Ok(None) };
                match t.next_from(at).map(|(n, e)| (n, e.clone())) {
                    None => None,
                    Some((n, (key, v))) => {
                        next = n;
                        Some(match kind {
                            IterKind::MapKeys | IterKind::SetValues => key,
                            IterKind::MapValues => v,
                            IterKind::SetEntries => Value::Obj(self.new_array(vec![key.clone(), key])),
                            _ => Value::Obj(self.new_array(vec![key, v])),
                        })
                    }
                }
            }
        };
        if let Kind::Iter(it) = self.heap.kind_mut(i) {
            it.next = next;
            if v.is_none() {
                it.object = None;
            }
        }
        Ok(v)
    }

    pub fn step_object(&mut self, v: Value, done: bool) -> Value {
        let (proto, root) = self.roots[Proto::Object as usize];
        let (from, shape) = self.step_shape;
        if proto == self.protos[Proto::Object as usize] && from == root && self.heap.is_shape(shape) {
            let o = self.heap.alloc_with(shape, 2, || Kind::Ordinary);
            let slots = &mut self.heap.get_mut(o).slots;
            slots.push(v);
            slots.push(Value::Bool(done));
            return self.keep(Value::Obj(o));
        }
        let o = self.plain_object();
        let root = self.heap.get(o).shape;
        self.heap.put(o, k::VALUE, v, crate::heap::Flags::ALL);
        self.heap.put(o, k::DONE, Value::Bool(done), crate::heap::Flags::ALL);
        self.step_shape = (root, self.heap.get(o).shape);
        Value::Obj(o)
    }

    // ---- for … in ----

    pub(crate) fn for_in(&mut self, v: &Value) -> Res {
        let mut keys = Vec::new();
        let object = if v.is_nullish() { self.plain_object() } else { self.to_object(v)? };
        let names = |vm: &mut Vm, shape, keys| {
            let proto = vm.proto(Proto::Object);
            Value::Obj(vm.alloc(Some(proto), Kind::Names(Box::new(Names { object, shape, keys, next: 0 }))))
        };
        if let Some(keys) = self.heap.plain_names(object)
            && self.adds_no_names(self.heap.proto(object))
        {
            let shape = self.heap.get(object).shape;
            return Ok(names(self, shape, keys));
        }
        let mut seen = crate::value::HashSet::default();
        let mut at = Some(object);
        while let Some(o) = at {
            let next = self.get_proto(o)?;
            for key in self.own_keys(o)? {
                if self.is_symbol(key) {
                    continue;
                }
                // Hidden names also hide those of the prototypes.
                let listed = self.get_own(o, key)?.is_some_and(|s| s.flags.has(crate::heap::Flags::ENUMERABLE));
                if (next.is_none() && o == object || seen.insert(key)) && listed {
                    keys.push(key);
                }
            }
            at = next;
        }
        Ok(names(self, crate::heap::NO_SHAPE, keys))
    }

    /// Whether a loop over the names of an object sees nothing of these
    /// prototypes.
    fn adds_no_names(&mut self, proto: Option<Obj>) -> bool {
        let Some(p) = proto else { return true };
        // New names do not always begin a new epoch, but there are more then.
        let up = |o: &Obj| self.heap.proto(*o);
        let count = std::iter::successors(proto, up).take(1000).map(|o| self.heap.get(o).slots.len()).sum();
        let now = (p, self.heap.epoch, self.heap.generation, count);
        if self.quiet == Some(now) {
            return true;
        }
        let mut at = proto;
        while let Some(o) = at {
            let object = self.heap.get(o);
            if !matches!(object.kind, Kind::Ordinary) || object.shape == crate::heap::NO_SHAPE {
                return false;
            }
            for (key, flags) in self.heap.keys(o) {
                if flags.has(crate::heap::Flags::ENUMERABLE) && !self.is_symbol(key) {
                    return false;
                }
            }
            at = self.heap.proto(o);
        }
        self.quiet = Some(now);
        true
    }

    /// The next name, or nothing at the end, if the object looks as before.
    pub(crate) fn for_in_quickly(&mut self, names: Obj) -> Option<Option<Value>> {
        let Kind::Names(state) = self.heap.kind(names) else { return None };
        let Some(key) = state.keys.get(state.next).copied() else { return Some(None) };
        if state.shape == NO_SHAPE || self.heap.get(state.object).shape != state.shape {
            return None;
        }
        if let Kind::Names(state) = self.heap.kind_mut(names) {
            state.next += 1;
        }
        Some(Some(self.key_value(key)))
    }

    pub(crate) fn for_in_next(&mut self, names: &Value) -> Res<Option<Value>> {
        let Value::Obj(n) = names else { return Ok(None) };
        loop {
            let Kind::Names(state) = self.heap.kind_mut(*n) else { return Ok(None) };
            let Some(key) = state.keys.get(state.next).copied() else { return Ok(None) };
            state.next += 1;
            let (object, shape) = (state.object, state.shape);
            // Deleted in the meantime?
            let is_same = shape != crate::heap::NO_SHAPE && self.heap.get(object).shape == shape;
            if is_same || self.has(object, key)? {
                return Ok(Some(self.key_value(key)));
            }
        }
    }

    // ---- yield* ----

    /// Passes a request on to the inner iterator. `Empty` means that it has
    /// no `return` method.
    pub(crate) fn delegate(&mut self, i: &Value, next: &Value, v: &Value, mode: &Value) -> Res {
        match mode {
            Value::Num(1.0) => {
                let f = self.get_v(i, k::THROW)?;
                if f.is_nullish() {
                    self.close_iterator(i)?;
                    return Err(self.type_error("The iterator does not provide a 'throw' method"));
                }
                self.call(&f, i.clone(), std::slice::from_ref(v))
            }
            Value::Num(2.0) => {
                let f = self.get_v(i, k::RETURN)?;
                if f.is_nullish() { Ok(Value::Empty) } else { self.call(&f, i.clone(), std::slice::from_ref(v)) }
            }
            _ => self.call(next, i.clone(), std::slice::from_ref(v)),
        }
    }
}

/// Passes a request on to an ordinary iterator and waits for the value.
fn wrapped_step(vm: &mut Vm, c: Call, mode: i32) -> Res {
    let Kind::Native(n) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
    let (i, next) = (n.data[0].clone(), n.data[1].clone());
    let args = vm.args(c).to_vec();
    let p = vm.new_promise();
    if let Err(e) = wrapped_request(vm, &i, &next, &args, mode, p) {
        vm.reject_promise(p, e);
    }
    Ok(Value::Obj(p))
}

fn wrapped_request(vm: &mut Vm, i: &Value, next: &Value, args: &[Value], mode: i32, p: Obj) -> Res<()> {
    let r = match mode {
        0 => vm.call(next, i.clone(), args)?,
        mode => {
            let f = vm.get_v(i, if mode == 1 { k::THROW } else { k::RETURN })?;
            if f.is_nullish() {
                if mode == 1 {
                    vm.close_iterator(i)?;
                    return Err(vm.type_error("The iterator does not provide a 'throw' method"));
                }
                let r = vm.step_object(args.first().cloned().unwrap_or_default(), true);
                vm.resolve_promise(p, r);
                return Ok(());
            }
            vm.call(&f, i.clone(), args)?
        }
    };
    if !matches!(r, Value::Obj(_)) {
        return Err(vm.type_error("Iterator result is not an object"));
    }
    let done = vm.get_v(&r, k::DONE)?.truthy();
    let v = vm.get_v(&r, k::VALUE)?;
    // Errors of the value end an iterator that could go on.
    let closes = !done && mode != 2;
    let v = match vm.to_promise(v) {
        Ok(v) => v,
        Err(e) => {
            if closes {
                let _ = vm.close_iterator(i);
            }
            return Err(e);
        }
    };
    let give = |vm: &mut Vm, c: Call| {
        let Kind::Native(n) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
        let (done, v) = (n.data[0].truthy(), vm.arg(c, 0));
        Ok(vm.step_object(v, done))
    };
    let close = |vm: &mut Vm, c: Call| {
        let Kind::Native(n) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
        let i = n.data[0].clone();
        let e = vm.arg(c, 0);
        let _ = vm.close_iterator(&i);
        Err(e)
    };
    let fulfilled = Some(vm.native_with("", 1, give, vec![Value::Bool(done)]));
    let rejected = closes.then(|| vm.native_with("", 1, close, vec![i.clone()]));
    vm.react(v, Reaction::Then { fulfilled, rejected, resolve: None, reject: None, promise: Some(p) });
    Ok(())
}
