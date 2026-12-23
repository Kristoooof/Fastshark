use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("Promise", 1, construct, Proto::Promise);
    vm.accessor(c, k::SPECIES, "[Symbol.species]", super::return_this, None);
    vm.methods(
        c,
        &[
            ("resolve", 1, resolve),
            ("reject", 1, reject),
            ("all", 1, |vm, c| combine(vm, c, Mode::All)),
            ("allSettled", 1, |vm, c| combine(vm, c, Mode::Settled)),
            ("any", 1, |vm, c| combine(vm, c, Mode::Any)),
            ("race", 1, |vm, c| combine(vm, c, Mode::Race)),
            ("withResolvers", 0, with_resolvers),
            ("try", 1, attempt),
        ],
    );
    let p = vm.proto(Proto::Promise);
    vm.methods(p, &[("then", 2, then), ("catch", 1, catch), ("finally", 1, finally)]);
    vm.tag(p, "Promise");
}

fn construct(vm: &mut Vm, c: Call) -> Res {
    if c.new_target.is_none() {
        return Err(vm.type_error("Promise constructor cannot be invoked without 'new'"));
    }
    let f = vm.callback(c, 0)?;
    let p = Promise { state: PromiseState::Pending, value: Value::Undefined, reactions: Vec::new(), handled: false };
    let p = vm.new_for(c, Proto::Promise, Kind::Promise(Box::new(p)))?;
    let (resolve, reject) = vm.settlers(p);
    if let Err(e) = vm.call(&f, Value::Undefined, &[resolve, reject.clone()]) {
        vm.call(&reject, Value::Undefined, &[e])?;
    }
    Ok(Value::Obj(p))
}

struct Capability {
    promise: Value,
    resolve: Value,
    reject: Value,
}

/// A new promise made by `constructor`, with the functions that settle it.
fn capability(vm: &mut Vm, constructor: &Value) -> Res<Capability> {
    if is_builtin(vm, constructor) {
        let p = vm.new_promise();
        let (resolve, reject) = vm.settlers(p);
        return Ok(Capability { promise: Value::Obj(p), resolve, reject });
    }
    let box_ = vm.new_array(vec![Value::Undefined, Value::Undefined]);
    let take = vm.native_with(
        "",
        2,
        |vm, c| {
            let (a, b) = (vm.arg(c, 0), vm.arg(c, 1));
            if let Kind::Native(n) = vm.heap.kind(c.callee)
                && let Value::Obj(o) = n.data[0]
                && let Kind::Array(items) = vm.heap.kind_mut(o)
            {
                *items = vec![a, b];
            }
            Ok(Value::Undefined)
        },
        vec![Value::Obj(box_)],
    );
    let promise = vm.construct(constructor, &[Value::Obj(take)], None)?;
    let found = vm.array_items(&Value::Obj(box_));
    if !found.iter().all(|f| vm.is_callable(f)) {
        return Err(vm.type_error("Promise resolve or reject function is not callable"));
    }
    Ok(Capability { promise, resolve: found[0].clone(), reject: found[1].clone() })
}

fn is_builtin(vm: &Vm, constructor: &Value) -> bool {
    let p = vm.proto(Proto::Promise);
    vm.heap.find(p, k::CONSTRUCTOR).is_some_and(|s| s.value.strict_eq(constructor))
}

fn resolve(vm: &mut Vm, c: Call) -> Res {
    let (this, v) = (vm.this(c), vm.arg(c, 0));
    resolve_with(vm, &this, v)
}

fn resolve_with(vm: &mut Vm, constructor: &Value, v: Value) -> Res {
    if let Value::Obj(o) = v
        && matches!(vm.heap.kind(o), Kind::Promise(_))
        && vm.get(o, k::CONSTRUCTOR)?.strict_eq(constructor)
    {
        return Ok(v);
    }
    let cap = capability(vm, constructor)?;
    vm.call(&cap.resolve, Value::Undefined, &[v])?;
    Ok(cap.promise)
}

fn reject(vm: &mut Vm, c: Call) -> Res {
    let (this, v) = (vm.this(c), vm.arg(c, 0));
    let cap = capability(vm, &this)?;
    vm.call(&cap.reject, Value::Undefined, &[v])?;
    Ok(cap.promise)
}

fn with_resolvers(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    let cap = capability(vm, &this)?;
    let o = vm.plain_object();
    for (key, v) in [(k::PROMISE, cap.promise), (k::RESOLVE, cap.resolve), (k::REJECT, cap.reject)] {
        vm.heap.put(o, key, v, crate::heap::Flags::ALL);
    }
    Ok(Value::Obj(o))
}

fn attempt(vm: &mut Vm, c: Call) -> Res {
    let (this, f) = (vm.this(c), vm.arg(c, 0));
    let args = vm.args(c).get(1..).unwrap_or_default().to_vec();
    let cap = capability(vm, &this)?;
    let (f, v) = match vm.call(&f, Value::Undefined, &args) {
        Ok(v) => (cap.resolve, v),
        Err(e) => (cap.reject, e),
    };
    vm.call(&f, Value::Undefined, &[v])?;
    Ok(cap.promise)
}

fn then(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    let p = match this {
        Value::Obj(p) if matches!(vm.heap.kind(p), Kind::Promise(_)) => p,
        _ => return Err(vm.wrong_this("Promise.prototype.then")),
    };
    let handler = |vm: &Vm, v: Value| if vm.is_callable(&v) { v.as_obj() } else { None };
    let (fulfilled, rejected) = (handler(vm, vm.arg(c, 0)), handler(vm, vm.arg(c, 1)));
    let mut constructor = vm.get(p, k::CONSTRUCTOR)?;
    if let Value::Obj(o) = constructor
        && !is_builtin(vm, &constructor)
    {
        constructor = vm.get(o, k::SPECIES)?;
    }
    if constructor.is_nullish() || is_builtin(vm, &constructor) {
        let next = vm.new_promise();
        let r = Reaction::Then { fulfilled, rejected, resolve: None, reject: None, promise: Some(next) };
        vm.react(p, r);
        return Ok(Value::Obj(next));
    }
    let cap = capability(vm, &constructor)?;
    let (resolve, reject) = (cap.resolve.as_obj(), cap.reject.as_obj());
    vm.react(p, Reaction::Then { fulfilled, rejected, resolve, reject, promise: None });
    Ok(cap.promise)
}

fn catch(vm: &mut Vm, c: Call) -> Res {
    let (this, f) = (vm.this(c), vm.arg(c, 0));
    vm.call_method(&this, k::THEN, &[Value::Undefined, f])
}

fn data(vm: &Vm, f: Obj, i: usize) -> Value {
    if let Kind::Native(n) = vm.heap.kind(f) { n.data[i].clone() } else { Value::Undefined }
}

fn finally(vm: &mut Vm, c: Call) -> Res {
    let (this, f) = (vm.this(c), vm.arg(c, 0));
    if !vm.is_callable(&f) {
        return vm.call_method(&this, k::THEN, &[f.clone(), f]);
    }
    // Runs the function, waits for it, and then goes on as before.
    fn run(vm: &mut Vm, c: Call) -> Res {
        let (f, failed, v) = (data(vm, c.callee, 0), data(vm, c.callee, 1), vm.arg(c, 0));
        let r = vm.call(&f, Value::Undefined, &[])?;
        let p = vm.to_promise(r)?;
        let go_on = vm.native_with(
            "",
            0,
            |vm, c| {
                let v = data(vm, c.callee, 0);
                if data(vm, c.callee, 1).truthy() { Err(v) } else { Ok(v) }
            },
            vec![v, failed],
        );
        vm.call_method(&Value::Obj(p), k::THEN, &[Value::Obj(go_on)])
    }
    let ok = vm.native_with("", 1, run, vec![f.clone(), Value::Bool(false)]);
    let failed = vm.native_with("", 1, run, vec![f, Value::Bool(true)]);
    vm.call_method(&this, k::THEN, &[Value::Obj(ok), Value::Obj(failed)])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    All,
    Settled,
    Any,
    Race,
}

/// `Promise.all` and its relatives.
fn combine(vm: &mut Vm, c: Call, mode: Mode) -> Res {
    let (this, items) = (vm.this(c), vm.arg(c, 0));
    let cap = capability(vm, &this)?;
    let result = (|| -> Res<()> {
        let resolve = vm.get_v(&this, k::RESOLVE)?;
        // Results, and how many are missing. One more, until all are known.
        let results = vm.new_array(Vec::new());
        let missing = vm.new_object(Proto::Object, Kind::Primitive(Value::Num(1.0)));
        let mut i = 0;
        let done = if mode == Mode::Any { cap.reject.clone() } else { cap.resolve.clone() };
        vm.iterate(&items, |vm, v| {
            let p = vm.call(&resolve, this.clone(), &[v])?;
            if mode == Mode::Race {
                vm.call_method(&p, k::THEN, &[cap.resolve.clone(), cap.reject.clone()])?;
                return Ok(true);
            }
            if let Kind::Array(r) = vm.heap.kind_mut(results) {
                r.push(Value::Undefined);
            }
            count(vm, missing, 1.0);
            let make = |vm: &mut Vm, status: &str| {
                let used = vm.new_object(Proto::Object, Kind::Primitive(Value::Bool(false)));
                let data = vec![
                    Value::Obj(results),
                    Value::Obj(missing),
                    Value::from(i),
                    done.clone(),
                    Value::str(status),
                    Value::Obj(used),
                    Value::Bool(mode == Mode::Any),
                ];
                Value::Obj(vm.native_with("", 1, collect, data))
            };
            let (ok, failed) = match mode {
                Mode::All => (make(vm, ""), cap.reject.clone()),
                Mode::Any => (cap.resolve.clone(), make(vm, "")),
                _ => (make(vm, "fulfilled"), make(vm, "rejected")),
            };
            i += 1;
            vm.call_method(&p, k::THEN, &[ok, failed])?;
            Ok(true)
        })?;
        if mode != Mode::Race && count(vm, missing, -1.0) == 0.0 {
            finish(vm, results, &done, mode == Mode::Any)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        vm.call(&cap.reject, Value::Undefined, &[e])?;
    }
    Ok(cap.promise)
}

fn count(vm: &mut Vm, o: Obj, by: f64) -> f64 {
    match vm.heap.kind_mut(o) {
        Kind::Primitive(Value::Num(n)) => {
            *n += by;
            *n
        }
        _ => 0.0,
    }
}

fn finish(vm: &mut Vm, results: Obj, done: &Value, any: bool) -> Res<()> {
    let mut v = Value::Obj(results);
    if any {
        v = vm.error(Proto::AggregateError, "All promises were rejected");
        if let Value::Obj(e) = v {
            vm.define_hidden(e, k::ERRORS, Value::Obj(results));
        }
    }
    vm.call(done, Value::Undefined, &[v]).map(drop)
}

fn collect(vm: &mut Vm, c: Call) -> Res {
    let mut v = vm.arg(c, 0);
    let Kind::Native(n) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
    let d = n.data.clone();
    let (Value::Obj(results), Value::Obj(missing), Value::Num(i), Value::Obj(used)) = (&d[0], &d[1], &d[2], &d[5])
    else {
        return Ok(Value::Undefined);
    };
    if let Kind::Primitive(flag) = vm.heap.kind_mut(*used)
        && std::mem::replace(flag, Value::Bool(true)).truthy()
    {
        return Ok(Value::Undefined);
    }
    if let Value::Str(status) = &d[4]
        && !status.is_empty()
    {
        let o = vm.plain_object();
        let name = if status.is("fulfilled") { k::VALUE } else { k::REASON };
        vm.heap.put(o, k::STATUS, d[4].clone(), crate::heap::Flags::ALL);
        vm.heap.put(o, name, v, crate::heap::Flags::ALL);
        v = Value::Obj(o);
    }
    if let Kind::Array(items) = vm.heap.kind_mut(*results) {
        items[*i as usize] = v;
    }
    if count(vm, *missing, -1.0) == 0.0 {
        finish(vm, *results, &d[3], d[6].truthy())?;
    }
    Ok(Value::Undefined)
}
