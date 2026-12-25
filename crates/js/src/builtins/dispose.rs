//! `using` and the objects that give back several things at once.

use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Value};
use crate::vm::{Call, Vm};

/// How something is given back.
const SYNC: f64 = 0.0;
const WAITS: f64 = 1.0;
/// By an ordinary method, whose result does not matter.
const WAITS_ANYWAY: f64 = 2.0;

/// The first item of a list of resources holds these.
const NEEDS_WAIT: i32 = 1;
const HAS_WAITED: i32 = 2;

pub fn install(vm: &mut Vm) {
    let error = vm.global_value("Error");
    let c = vm.constructor("SuppressedError", 3, suppressed_error, Proto::SuppressedError);
    vm.heap.set_proto(c, error.as_obj());
    let p = vm.proto(Proto::SuppressedError);
    vm.define_hidden(p, k::NAME, Value::str("SuppressedError"));
    vm.define_hidden(p, k::MESSAGE, Value::str(""));

    vm.constructor("DisposableStack", 0, |vm, c| new_stack(vm, c, false), Proto::DisposableStack);
    let p = vm.proto(Proto::DisposableStack);
    vm.methods(
        p,
        &[
            ("use", 1, |vm, c| add(vm, c, false)),
            ("adopt", 2, |vm, c| adopt(vm, c, false)),
            ("defer", 1, |vm, c| defer(vm, c, false)),
            ("move", 0, |vm, c| move_stack(vm, c, false)),
        ],
    );
    let f = vm.method(p, "dispose", 0, dispose);
    vm.heap.put(p, k::DISPOSE, Value::Obj(f), Flags::HIDDEN);
    vm.getter(p, "disposed", |vm, c| stack(vm, c, false).map(|s| Value::Bool(s.1)));
    vm.tag(p, "DisposableStack");

    vm.constructor("AsyncDisposableStack", 0, |vm, c| new_stack(vm, c, true), Proto::AsyncDisposableStack);
    let p = vm.proto(Proto::AsyncDisposableStack);
    vm.methods(
        p,
        &[
            ("use", 1, |vm, c| add(vm, c, true)),
            ("adopt", 2, |vm, c| adopt(vm, c, true)),
            ("defer", 1, |vm, c| defer(vm, c, true)),
            ("move", 0, |vm, c| move_stack(vm, c, true)),
        ],
    );
    let f = vm.method(p, "disposeAsync", 0, dispose_async);
    vm.heap.put(p, k::ASYNC_DISPOSE, Value::Obj(f), Flags::HIDDEN);
    vm.getter(p, "disposed", |vm, c| stack(vm, c, true).map(|s| Value::Bool(s.1)));
    vm.tag(p, "AsyncDisposableStack");

    let p = vm.proto(Proto::Iterator);
    vm.method_at(p, k::DISPOSE, "[Symbol.dispose]", 0, |vm, c| {
        let this = vm.this(c);
        let f = vm.get_v(&this, k::RETURN)?;
        if !f.is_nullish() {
            vm.call(&f, this, &[])?;
        }
        Ok(Value::Undefined)
    });
    let p = vm.proto(Proto::AsyncIterator);
    vm.method_at(p, k::ASYNC_DISPOSE, "[Symbol.asyncDispose]", 0, |vm, c| {
        let (this, p) = (vm.this(c), vm.new_promise());
        let r = vm.get_v(&this, k::RETURN).and_then(|f| {
            if f.is_nullish() {
                return Ok(None);
            }
            let v = vm.call(&f, this, &[Value::Undefined])?;
            vm.to_promise(v).map(Some)
        });
        match r {
            Ok(None) => vm.resolve_promise(p, Value::Undefined),
            Ok(Some(v)) => {
                let fulfilled = Some(vm.native("", 1, |_, _| Ok(Value::Undefined)));
                let r = Reaction::Then { fulfilled, rejected: None, resolve: None, reject: None, promise: Some(p) };
                vm.react(v, r);
            }
            Err(e) => vm.reject_promise(p, e),
        }
        Ok(Value::Obj(p))
    });
}

fn suppressed_error(vm: &mut Vm, c: Call) -> Res {
    let e = vm.new_for(c, Proto::SuppressedError, Kind::Error)?;
    let message = vm.arg(c, 2);
    if !message.is_undefined() {
        let m = vm.to_str(&message)?;
        vm.define_hidden(e, k::MESSAGE, Value::Str(m));
    }
    let (error, suppressed) = (vm.arg(c, 0), vm.arg(c, 1));
    vm.define_hidden(e, k::ERROR, error);
    vm.define_hidden(e, k::SUPPRESSED, suppressed);
    vm.add_stack(e);
    Ok(Value::Obj(e))
}

impl Vm {
    /// What to call to give `v` back, with how to do it. `None`: there is
    /// nothing to remember.
    pub(crate) fn dispose_method(&mut self, v: &Value, is_async: bool) -> Res<Option<(Value, f64)>> {
        if v.is_nullish() {
            return Ok(is_async.then_some((Value::Undefined, WAITS)));
        }
        if !matches!(v, Value::Obj(_)) {
            return Err(self.type_error("only objects can be used here"));
        }
        let mut f = Value::Undefined;
        if is_async {
            f = self.get_v(v, k::ASYNC_DISPOSE)?;
        }
        let mut how = if is_async { WAITS } else { SYNC };
        if f.is_nullish() {
            f = self.get_v(v, k::DISPOSE)?;
            if is_async {
                how = WAITS_ANYWAY;
            }
        }
        if !self.is_callable(&f) {
            return Err(self.type_error("the object has no function to dispose of it"));
        }
        Ok(Some((f, how)))
    }

    pub(crate) fn push_resource(&mut self, list: Obj, v: Value, (f, how): (Value, f64)) {
        if let Kind::Array(items) = self.heap.kind_mut(list) {
            if items.is_empty() {
                items.push(Value::Num(0.0));
            }
            items.extend([v, f, Value::Num(how)]);
        }
    }

    /// Adds an error to one that is on its way already.
    pub(crate) fn suppress(&mut self, e: Value, failed: &mut Option<Value>) {
        let Some(old) = failed.take() else {
            *failed = Some(e);
            return;
        };
        self.keep(old.clone());
        self.keep(e.clone());
        let o = self.new_object(Proto::SuppressedError, Kind::Error);
        self.define_hidden(o, k::ERROR, e);
        self.define_hidden(o, k::SUPPRESSED, old);
        self.add_stack(o);
        *failed = Some(self.keep(Value::Obj(o)));
    }

    /// Gives back the things in a list, the last one first. Stops with
    /// something to wait for, or at the end.
    pub(crate) fn dispose_next(&mut self, list: Obj, failed: &mut Option<Value>) -> Option<Value> {
        loop {
            let Kind::Array(items) = self.heap.kind_mut(list) else { return None };
            let state = match items.first() {
                Some(Value::Num(n)) => *n as i32,
                _ => return None,
            };
            let lacks_wait = state == NEEDS_WAIT;
            if items.len() < 4 {
                items.clear();
                return lacks_wait.then_some(Value::Undefined);
            }
            let n = items.len();
            let how = if let Value::Num(n) = items[n - 1] { n } else { SYNC };
            if how == SYNC && lacks_wait {
                items[0] = Value::Num(0.0);
                return Some(Value::Undefined);
            }
            let (v, f) = (items[n - 3].clone(), items[n - 2].clone());
            items.truncate(n - 3);
            if f.is_undefined() {
                items[0] = Value::Num(f64::from(state | NEEDS_WAIT));
                continue;
            }
            self.keep(v.clone());
            self.keep(f.clone());
            let r = self.call(&f, v, &[]);
            let r = match (r, how) {
                (Err(e), WAITS_ANYWAY) => {
                    let p = self.new_promise();
                    self.reject_promise(p, e);
                    Value::Obj(p)
                }
                (Err(e), _) => {
                    self.keep(e.clone());
                    self.suppress(e, failed);
                    continue;
                }
                (Ok(_), SYNC) => continue,
                (Ok(_), WAITS_ANYWAY) => Value::Undefined,
                (Ok(v), _) => v,
            };
            if let Kind::Array(items) = self.heap.kind_mut(list)
                && let Some(first) = items.first_mut()
            {
                *first = Value::Num(f64::from(state | HAS_WAITED));
            }
            return Some(self.keep(r));
        }
    }
}

// ---- The two stacks ----

fn tag(is_async: bool) -> Tag {
    if is_async { Tag::AsyncDisposer } else { Tag::Disposer }
}

fn new_stack(vm: &mut Vm, c: Call, is_async: bool) -> Res {
    vm.needs_new(c, if is_async { "AsyncDisposableStack" } else { "DisposableStack" })?;
    let list = vm.new_array(Vec::new());
    let proto = if is_async { Proto::AsyncDisposableStack } else { Proto::DisposableStack };
    vm.new_for(c, proto, Kind::Slots(tag(is_async), vec![Value::Obj(list)])).map(Value::Obj)
}

/// The list, and whether it was disposed of already.
fn stack(vm: &mut Vm, c: Call, is_async: bool) -> Res<(Obj, bool)> {
    let this = vm.this(c);
    if let Value::Obj(o) = this
        && let Kind::Slots(t, slots) = vm.heap.kind(o)
        && *t == tag(is_async)
    {
        return Ok((slots[0].as_obj().unwrap_or(o), slots.len() > 1));
    }
    Err(vm.type_error("this is not a stack of disposable things"))
}

fn open_stack(vm: &mut Vm, c: Call, is_async: bool) -> Res<Obj> {
    match stack(vm, c, is_async)? {
        (_, true) => Err(vm.reference_error("the stack was disposed of already")),
        (list, _) => Ok(list),
    }
}

fn close(vm: &mut Vm, c: Call) {
    if let Value::Obj(o) = vm.this(c)
        && let Kind::Slots(_, slots) = vm.heap.kind_mut(o)
    {
        slots.push(Value::Undefined);
    }
}

fn add(vm: &mut Vm, c: Call, is_async: bool) -> Res {
    let (list, v) = (open_stack(vm, c, is_async)?, vm.arg(c, 0));
    if let Some(m) = vm.dispose_method(&v, is_async)? {
        vm.push_resource(list, v.clone(), m);
    }
    Ok(v)
}

fn adopt(vm: &mut Vm, c: Call, is_async: bool) -> Res {
    let (list, v, f) = (open_stack(vm, c, is_async)?, vm.arg(c, 0), vm.arg(c, 1));
    if !vm.is_callable(&f) {
        return Err(vm.type_error("a function is needed here"));
    }
    let call = |vm: &mut Vm, c: Call| {
        let Kind::Native(n) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
        let (v, f) = (n.data[0].clone(), n.data[1].clone());
        vm.call(&f, Value::Undefined, &[v])
    };
    let f = vm.native_with("", 0, call, vec![v.clone(), f]);
    vm.push_resource(list, Value::Undefined, (Value::Obj(f), if is_async { WAITS } else { SYNC }));
    Ok(v)
}

fn defer(vm: &mut Vm, c: Call, is_async: bool) -> Res {
    let (list, f) = (open_stack(vm, c, is_async)?, vm.arg(c, 0));
    if !vm.is_callable(&f) {
        return Err(vm.type_error("a function is needed here"));
    }
    vm.push_resource(list, Value::Undefined, (f, if is_async { WAITS } else { SYNC }));
    Ok(Value::Undefined)
}

fn move_stack(vm: &mut Vm, c: Call, is_async: bool) -> Res {
    let list = open_stack(vm, c, is_async)?;
    let proto = if is_async { Proto::AsyncDisposableStack } else { Proto::DisposableStack };
    let new = vm.new_object(proto, Kind::Slots(tag(is_async), vec![Value::Obj(list)]));
    let empty = vm.new_array(Vec::new());
    if let Value::Obj(o) = vm.this(c)
        && let Kind::Slots(_, slots) = vm.heap.kind_mut(o)
    {
        slots[0] = Value::Obj(empty);
    }
    close(vm, c);
    Ok(Value::Obj(new))
}

fn dispose(vm: &mut Vm, c: Call) -> Res {
    let (list, done) = stack(vm, c, false)?;
    if !done {
        close(vm, c);
        let mut failed = None;
        while vm.dispose_next(list, &mut failed).is_some() {}
        if let Some(e) = failed {
            return Err(e);
        }
    }
    Ok(Value::Undefined)
}

fn dispose_async(vm: &mut Vm, c: Call) -> Res {
    let p = vm.new_promise();
    match stack(vm, c, true) {
        Err(e) => vm.reject_promise(p, e),
        Ok((_, true)) => vm.resolve_promise(p, Value::Undefined),
        Ok((list, _)) => {
            close(vm, c);
            go_on(vm, list, p, None);
        }
    }
    Ok(Value::Obj(p))
}

/// Gives things back until there is something to wait for.
fn go_on(vm: &mut Vm, list: Obj, p: Obj, mut failed: Option<Value>) {
    while let Some(v) = vm.dispose_next(list, &mut failed) {
        let v = match vm.to_promise(v) {
            Ok(v) => v,
            Err(e) => {
                vm.suppress(e, &mut failed);
                continue;
            }
        };
        let data: Vec<Value> = [Value::Obj(list), Value::Obj(p)].into_iter().chain(failed.clone()).collect();
        let fulfilled = Some(vm.native_with("", 1, |vm, c| resumed(vm, c, false), data.clone()));
        let rejected = Some(vm.native_with("", 1, |vm, c| resumed(vm, c, true), data));
        vm.react(v, Reaction::Then { fulfilled, rejected, resolve: None, reject: None, promise: None });
        return;
    }
    match failed {
        Some(e) => vm.reject_promise(p, e),
        None => vm.resolve_promise(p, Value::Undefined),
    }
}

fn resumed(vm: &mut Vm, c: Call, fails: bool) -> Res {
    let Kind::Native(n) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
    let (Value::Obj(list), Value::Obj(p)) = (&n.data[0], &n.data[1]) else { return Ok(Value::Undefined) };
    let (list, p, mut failed) = (*list, *p, n.data.get(2).cloned());
    if fails {
        let e = vm.arg(c, 0);
        vm.suppress(e, &mut failed);
    }
    go_on(vm, list, p, failed);
    Ok(Value::Undefined)
}
