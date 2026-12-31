//! Promises, waiting jobs and `async` functions.

use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Value};
use crate::vm::{Call, Job, Stop, Vm};

fn settle_native(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let Kind::Native(n) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
    let (Value::Obj(p), Value::Obj(used), Value::Bool(ok)) = (n.data[0].clone(), n.data[1].clone(), n.data[2].clone())
    else {
        return Ok(Value::Undefined);
    };
    // Both functions of a pair share one flag; only the first call counts.
    if let Kind::Primitive(flag) = vm.heap.kind_mut(used)
        && std::mem::replace(flag, Value::Bool(true)).truthy()
    {
        return Ok(Value::Undefined);
    }
    if ok {
        vm.resolve_promise(p, v)
    } else {
        vm.reject_promise(p, v)
    }
    Ok(Value::Undefined)
}

impl Vm {
    pub fn new_promise(&mut self) -> Obj {
        let p =
            Promise { state: PromiseState::Pending, value: Value::Undefined, reactions: Vec::new(), handled: false };
        self.new_object(Proto::Promise, Kind::Promise(Box::new(p)))
    }

    /// The functions that settle a promise.
    pub fn settlers(&mut self, p: Obj) -> (Value, Value) {
        let used = self.new_object(Proto::Object, Kind::Primitive(Value::Bool(false)));
        let make = |vm: &mut Vm, ok: bool| {
            let data = vec![Value::Obj(p), Value::Obj(used), Value::Bool(ok)];
            Value::Obj(vm.native_with("", 1, settle_native, data))
        };
        (make(self, true), make(self, false))
    }

    pub fn promise_mut(&mut self, p: Obj) -> Option<&mut Promise> {
        if let Kind::Promise(p) = self.heap.kind_mut(p) { Some(p) } else { None }
    }

    pub fn resolve_promise(&mut self, p: Obj, v: Value) {
        if let Value::Obj(o) = v {
            if o == p {
                let e = self.type_error("Chaining cycle detected for promise");
                return self.reject_promise(p, e);
            }
            match self.get(o, k::THEN) {
                Err(e) => return self.reject_promise(p, e),
                Ok(then) if self.is_callable(&then) => {
                    self.jobs.push_back(Job::Adopt { promise: p, thenable: v, then });
                    return;
                }
                Ok(_) => {}
            }
        }
        self.settle(p, PromiseState::Fulfilled, v);
    }

    pub fn reject_promise(&mut self, p: Obj, e: Value) {
        let unheard = self.promise_mut(p).is_some_and(|p| !p.handled && p.state == PromiseState::Pending);
        if unheard {
            self.rejected.push(p);
        }
        self.settle(p, PromiseState::Rejected, e);
    }

    fn settle(&mut self, p: Obj, state: PromiseState, v: Value) {
        let Some(promise) = self.promise_mut(p) else { return };
        if promise.state != PromiseState::Pending {
            return;
        }
        (promise.state, promise.value) = (state, v.clone());
        for r in std::mem::take(&mut promise.reactions) {
            self.jobs.push_back(Job::Reaction(r, v.clone(), state == PromiseState::Rejected));
        }
    }

    /// Runs the reaction once the promise is settled.
    pub fn react(&mut self, p: Obj, r: Reaction) {
        let Some(promise) = self.promise_mut(p) else { return };
        promise.handled = true;
        match promise.state {
            PromiseState::Pending => promise.reactions.push(r),
            state => {
                let v = promise.value.clone();
                self.rejected.retain(|x| *x != p);
                self.jobs.push_back(Job::Reaction(r, v, state == PromiseState::Rejected));
            }
        }
    }

    /// `Promise.resolve(v)`
    pub fn to_promise(&mut self, v: Value) -> Res<Obj> {
        if let Value::Obj(o) = v
            && matches!(self.heap.kind(o), Kind::Promise(_))
        {
            let c = self.get(o, k::CONSTRUCTOR)?;
            if self.is_usual(&c, Proto::Promise) {
                return Ok(o);
            }
        }
        let p = self.new_promise();
        self.resolve_promise(p, v);
        Ok(p)
    }

    // ---- Jobs ----

    /// Everything that waits for the running script to end.
    pub fn run_jobs(&mut self) {
        // Jobs never run inside of each other.
        if std::mem::replace(&mut self.in_jobs, true) {
            return;
        }
        while let Some(job) = self.jobs.pop_front() {
            self.poll_waits();
            if self.terminated {
                self.jobs.clear();
                break;
            }
            self.scoped(&[], |vm| vm.run_job(job));
            if self.heap.is_due() {
                self.collect_some();
            }
        }
        self.in_jobs = false;
    }

    /// Whether `then` would only look at the usual things.
    fn is_simple_promise(&self, p: Obj) -> bool {
        let promise = self.proto(Proto::Promise);
        self.heap.proto(p) == Some(promise)
            && self.heap.find(p, k::CONSTRUCTOR).is_none()
            && self.heap.find(promise, k::CONSTRUCTOR).is_some_and(|s| self.is_usual(&s.value, Proto::Promise))
    }

    fn run_job(&mut self, job: Job) {
        match job {
            Job::Reaction(Reaction::Resume(g), v, failed) => self.resume_async(g, i32::from(failed), v),
            Job::Reaction(Reaction::Then { fulfilled, rejected, resolve, reject, promise }, v, failed) => {
                let handler = if failed { rejected } else { fulfilled };
                [handler, resolve, reject, promise].into_iter().flatten().for_each(|o| drop(self.keep(Value::Obj(o))));
                let result = match handler {
                    Some(f) => {
                        self.keep(v.clone());
                        self.call(&Value::Obj(f), Value::Undefined, &[v])
                    }
                    None if failed => Err(v),
                    None => Ok(v),
                };
                match (result, promise) {
                    (Ok(v), Some(p)) => self.resolve_promise(p, v),
                    (Err(e), Some(p)) => self.reject_promise(p, e),
                    (r, None) => {
                        let (f, v) = match r {
                            Ok(v) => (resolve, v),
                            Err(e) => (reject, e),
                        };
                        if let Some(f) = f {
                            let _ = self.call(&Value::Obj(f), Value::Undefined, &[v]);
                        }
                    }
                }
            }
            Job::Adopt { promise, thenable, then } => {
                [Value::Obj(promise), thenable.clone(), then.clone()].into_iter().for_each(|v| drop(self.keep(v)));
                // A promise of ours needs no functions in between.
                if let Value::Obj(t) = thenable
                    && self.is_simple_promise(t)
                    && matches!(self.heap.kind(t), Kind::Promise(_))
                    && matches!(&then, Value::Obj(f) if matches!(self.heap.kind(*f), Kind::Native(_)))
                {
                    let r = Reaction::Then {
                        fulfilled: None,
                        rejected: None,
                        resolve: None,
                        reject: None,
                        promise: Some(promise),
                    };
                    return self.react(t, r);
                }
                let (resolve, reject) = self.settlers(promise);
                if let Err(e) = self.call(&then, thenable, &[resolve, reject.clone()]) {
                    let _ = self.call(&reject, Value::Undefined, &[e]);
                }
            }
            Job::Call(f, args) => {
                args.iter().chain([&f]).for_each(|v| drop(self.keep(v.clone())));
                let _ = self.call(&f, Value::Undefined, &args);
            }
        }
    }

    // ---- async functions ----

    pub(crate) fn resume_async(&mut self, g: Obj, mode: i32, v: Value) {
        self.keep(Value::Obj(g));
        self.keep(v.clone());
        let r = self.resume(g, mode, v);
        self.after_async(g, r);
    }

    /// An `async` function stopped or ended.
    pub(crate) fn after_async(&mut self, g: Obj, r: Res) {
        self.keep(Value::Obj(g));
        let (Ok(v) | Err(v)) = &r;
        self.keep(v.clone());
        let Kind::Generator(state) = self.heap.kind(g) else { return };
        let promise = state.promise;
        if r.is_ok() && self.stopped == Stop::Await {
            return self.wait_for(g, r.unwrap_or_default());
        }
        if r.is_ok() && self.stopped == Stop::Ready {
            return;
        }
        let Some(p) = promise else { return self.after_async_generator(g, r) };
        match r {
            Ok(v) => self.resolve_promise(p, v),
            Err(e) => self.reject_promise(p, e),
        }
    }

    fn wait_for(&mut self, g: Obj, v: Value) {
        match self.to_promise(v) {
            Ok(p) => self.react(p, Reaction::Resume(g)),
            Err(e) => self.resume_async(g, 1, e),
        }
    }

    // ---- async generators ----

    /// `next`, `throw` and `return` of an `async` generator.
    pub fn async_generator_request(&mut self, g: Value, mode: i32, v: Value) -> Res {
        let p = self.new_promise();
        let Value::Obj(g) = g else {
            let e = self.type_error("not an async generator");
            self.reject_promise(p, e);
            return Ok(Value::Obj(p));
        };
        let Some(state) = (match self.heap.kind_mut(g) {
            Kind::Generator(g) if g.is_async => Some(g),
            _ => None,
        }) else {
            let e = self.type_error("not an async generator");
            self.reject_promise(p, e);
            return Ok(Value::Obj(p));
        };
        state.queue.push_back((mode, v, p));
        if state.queue.len() == 1 {
            self.next_request(g);
        }
        Ok(Value::Obj(p))
    }

    fn next_request(&mut self, g: Obj) {
        let Kind::Generator(state) = self.heap.kind_mut(g) else { return };
        let Some((mode, v, p)) = state.queue.front().cloned() else { return };
        let phase = state.state;
        if phase == GeneratorState::Running {
            return;
        }
        if phase == GeneratorState::Done || phase == GeneratorState::Start && mode != 0 {
            state.state = GeneratorState::Done;
            state.frame = None;
            state.queue.pop_front();
            match mode {
                0 => {
                    let r = self.step_object(Value::Undefined, true);
                    self.resolve_promise(p, r);
                }
                1 => self.reject_promise(p, v),
                _ => match self.to_promise(v) {
                    // The value itself may be a promise.
                    Ok(inner) => {
                        let done = Value::Obj(self.native_with("", 1, step_done, Vec::new()));
                        let r = Reaction::Then {
                            fulfilled: done.as_obj(),
                            rejected: None,
                            resolve: None,
                            reject: None,
                            promise: Some(p),
                        };
                        self.react(inner, r);
                    }
                    Err(e) => self.reject_promise(p, e),
                },
            }
            return self.next_request(g);
        }
        self.resume_async(g, mode, v);
    }

    fn after_async_generator(&mut self, g: Obj, r: Res) {
        let done = self.stopped != Stop::Yield;
        let Kind::Generator(state) = self.heap.kind_mut(g) else { return };
        let Some((_, _, p)) = state.queue.pop_front() else { return };
        match r {
            Ok(v) => {
                let step = self.step_object(v, done);
                self.resolve_promise(p, step);
            }
            Err(e) => self.reject_promise(p, e),
        }
        self.next_request(g);
    }

    /// Promises that failed and that nobody ever listened to.
    pub fn take_rejected(&mut self) -> Vec<Value> {
        let all = std::mem::take(&mut self.rejected);
        let mut out = Vec::new();
        for p in all {
            if let Some(p) = self.promise_mut(p)
                && !p.handled
            {
                out.push(p.value.clone());
            }
        }
        out
    }

    pub fn native_with(&mut self, name: &str, length: u32, f: Native, data: Vec<Value>) -> Obj {
        let o = self.new_object(
            Proto::Function,
            Kind::Native(Box::new(NativeFunction {
                f,
                quick: None,
                field: None,
                is_constructor: false,
                realm: self.realm,
                data,
            })),
        );
        self.heap.put(o, k::LENGTH, Value::Num(f64::from(length)), crate::heap::Flags::CONFIGURABLE);
        self.heap.put(o, k::NAME, Value::str(name), crate::heap::Flags::CONFIGURABLE);
        o
    }
}

fn step_done(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    Ok(vm.step_object(v, true))
}
