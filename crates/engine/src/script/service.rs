//! Service workers as scripts see them, from both sides. What happens with
//! them is decided in `services.rs`.

use super::host::{buffer, bytes_of};
use super::nodes::{arg_text, exception, text_value};
use super::{Msg, World, call_back, hook, report, worker, world};
use crate::crypto::{self, Arg};
use crate::net::{Answered, Fetched};
use crate::services::{Event, Seen, State, Worker};
use fastshark_js::object::{Kind, Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use fastshark_js::wasm::Module;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use url::Url;

const NOTHING: Res = Ok(Value::Undefined);
/// A worker ends when it has had nothing to do for this long.
const REST: Duration = Duration::from_secs(20);

/// Set in the world of a service worker.
pub struct Duty {
    pub worker: Arc<Worker>,
    /// Events that are not over yet.
    open: usize,
    last: Instant,
    /// The script itself did not work.
    pub failed: bool,
    /// Those who wait until it has run.
    starting: Vec<u64>,
}

impl Duty {
    pub fn new(worker: Arc<Worker>) -> Duty {
        Duty { worker, open: 0, last: Instant::now(), failed: false, starting: Vec::new() }
    }

    /// When it may go, if nothing happens.
    pub fn until(&self) -> Option<Instant> {
        (self.open == 0).then_some(self.last + REST)
    }
}

/// Makes the arguments for a callback, in the thread of the page.
pub type Make = Box<dyn FnOnce(&mut Vm) -> Vec<Value> + Send>;

impl World {
    /// Who asks when this world needs something. Service workers are nobody,
    /// as they would have to answer themselves.
    pub fn client(&self) -> Option<u64> {
        self.duty.is_none().then_some(self.number)
    }

    pub fn enter_services(&self) {
        if self.duty.is_none() {
            let e = &self.engine;
            e.services.enter(e, self.number, &self.url, self.inbox.clone(), !self.worker);
        }
    }

    /// Does something elsewhere, and calls back with the result.
    pub fn later(&self, callback: usize, f: impl FnOnce() -> Make + Send + 'static) {
        self.background(move |tx| {
            let _ = tx.send(Msg::Done(callback, f()));
        });
    }
}

/// `(what, arguments, callback)`: see `crypto.rs`. Quick things are done at
/// once; then the result comes back, and otherwise nothing.
fn crypt(vm: &mut Vm, c: Call) -> Res {
    let (what, all) = (arg_text(vm, c, 0)?, vm.arg(c, 1));
    let mut size = 0;
    let mut args = Vec::new();
    for v in vm.array_items(&all) {
        args.push(match &v {
            Value::Num(n) => Arg::Number(*n),
            Value::Str(_) => Arg::Text(vm.display(&v)),
            _ => {
                let b = bytes_of(vm, &v).unwrap_or_default();
                size += b.len();
                Arg::Bytes(b)
            }
        });
    }
    let value = |vm: &mut Vm, r: Result<Vec<Vec<u8>>, &'static str>| match r {
        Ok(all) => {
            let all = all.into_iter().map(|b| buffer(vm, b)).collect();
            Value::Obj(vm.new_array(all))
        }
        Err(e) => text_value(e),
    };
    if size < 200_000 && !matches!(&*what, "pbkdf2" | "rsa-make" | "rsa-sign" | "rsa-open") {
        let r = crypto::call(&what, args);
        return Ok(value(vm, r));
    }
    let f = vm.arg(c, 2);
    let callback = vm.hold(f);
    world(vm).later(callback, move || {
        let r = crypto::call(&what, args);
        Box::new(move |vm| vec![value(vm, r)])
    });
    NOTHING
}

/// `(bytes, name for errors, callback)`: gives a module, or an error.
fn compile(vm: &mut Vm, c: Call) -> Res {
    let bytes = bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    let (what, f) = (arg_text(vm, c, 1)?, vm.arg(c, 2));
    if let Err(why) = super::host::guard(vm, None) {
        let e = vm.error(fastshark_js::realm::Proto::WasmCompileError, &format!("{what}: {why}"));
        return vm.call(&f, Value::Undefined, &[Value::Null, e]);
    }
    let callback = vm.hold(f);
    world(vm).later(callback, move || {
        let m = Module::shared(&bytes);
        Box::new(move |vm| match m {
            Ok(m) => vec![Value::Obj(vm.module_object(m))],
            Err(w) => vec![Value::Null, vm.module_error(&what, &w)],
        })
    });
    NOTHING
}

/// The bytes that a module was made of. `null` for other objects of
/// `WebAssembly`, and nothing for everything else.
fn module_bytes(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    if let Some(m) = vm.module_of(&v) {
        return Ok(buffer(vm, m.bytes.to_vec()));
    }
    let own = v.as_obj().is_some_and(|o| matches!(vm.heap.kind(o), Kind::Wasm(_)));
    Ok(if own { Value::Null } else { Value::Undefined })
}

fn module_from(vm: &mut Vm, c: Call) -> Res {
    let bytes = bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    Ok(Module::shared(&bytes).map_or(Value::Null, |m| Value::Obj(vm.module_object(m))))
}

pub fn done(vm: &mut Vm, callback: usize, make: Make) {
    vm.enter(|vm| {
        let f = vm.held.get(callback).cloned().flatten().unwrap_or(Value::Undefined);
        vm.release(callback);
        let args = make(vm);
        call_back(vm, &f, &args);
    });
}

/// Something about a worker has changed.
pub fn changed(vm: &mut Vm, id: u64, state: Option<State>, seen: Seen) {
    vm.enter(|vm| {
        let seen = value_of(vm, seen);
        let args = [Value::Num(id as f64), state.map_or(Value::Null, |s| text_value(s.name())), seen];
        if let Err(e) = hook(vm, "serviceNews", &args) {
            report(vm, e);
        }
    });
}

/// A list of version, number of the controlling worker, and all
/// registrations: number, scope, and the workers that install, wait and are
/// active.
fn value_of(vm: &mut Vm, seen: Seen) -> Value {
    let mut all = Vec::new();
    for (id, scope, workers) in seen.all {
        let mut one = vec![Value::Num(id as f64), text_value(&scope)];
        for w in workers {
            let w = w.map(|(id, script, state)| vec![Value::Num(id as f64), text_value(&script), text_value(state)]);
            one.push(w.map_or(Value::Null, |w| Value::Obj(vm.new_array(w))));
        }
        all.push(Value::Obj(vm.new_array(one)));
    }
    let all = Value::Obj(vm.new_array(all));
    let by = seen.by.map_or(Value::Null, |n| Value::Num(n as f64));
    Value::Obj(vm.new_array(vec![Value::Num(seen.version as f64), by, all]))
}

/// The script has run, or failed to.
pub fn began(vm: &mut Vm) {
    let w = world(vm);
    w.worker_begins = false;
    let hears = w.listened.contains("fetch");
    let Some(d) = &mut w.duty else { return };
    d.worker.fetches.store(hears, Ordering::Relaxed);
    for t in d.starting.drain(..) {
        let r = if d.failed { Err(String::new()) } else { Ok(nothing(&w.url)) };
        w.engine.services.done(t, Some(r));
    }
}

fn nothing(url: &Url) -> Fetched {
    let (redirected, status, kind) = (false, 200, Answered::Basic);
    let (status_text, headers, body) = Default::default();
    Fetched { url: url.clone(), redirected, status, status_text, headers, body, kind }
}

/// `(whether it failed)`: a module has run.
fn module_began(vm: &mut Vm, c: Call) -> Res {
    let bad = vm.arg(c, 0).truthy();
    if let Some(d) = &mut world(vm).duty {
        d.failed |= bad;
    }
    began(vm);
    NOTHING
}

/// An event for this service worker.
pub fn event(vm: &mut Vm, ticket: u64, e: Event) {
    let w = world(vm);
    let running = w.worker_begins;
    let Some(d) = &mut w.duty else { return };
    if let Event::Start = e {
        d.starting.push(ticket);
        if !running {
            began(vm);
        }
        return;
    }
    (d.open, d.last) = (d.open + 1, Instant::now());
    vm.enter(|vm| {
        let mut args = vec![Value::Num(ticket as f64)];
        match e {
            Event::Start => {}
            Event::Install => args.push(text_value("install")),
            Event::Activate => args.push(text_value("activate")),
            Event::Note(is_click, about) => {
                args.extend([text_value(if is_click { "noteclick" } else { "noteclose" }), text_value(&about)]);
            }
            Event::Fetch(a) => {
                args.push(text_value("fetch"));
                let headers = a.headers.iter().flat_map(|(k, v)| [text_value(k), text_value(v)]).collect();
                let headers = Value::Obj(vm.new_array(headers));
                let body = a.body.map_or(Value::Null, |b| buffer(vm, b));
                args.extend([text_value(a.url.as_str()), text_value(&a.method), headers, body]);
                args.extend([
                    text_value(a.mode),
                    text_value(a.destination),
                    Value::Num(a.client as f64),
                    text_value(&a.referrer),
                ]);
            }
        }
        if let Err(e) = hook(vm, "serve", &args) {
            report(vm, e);
        }
    });
}

fn number(vm: &Vm, c: Call, i: usize) -> u64 {
    if let Value::Num(n) = vm.arg(c, i) { n as u64 } else { 0 }
}

/// `(ticket, reply)`: the answer to an event. A text says what went wrong.
fn served(vm: &mut Vm, c: Call) -> Res {
    let (ticket, v) = (number(vm, c, 0), vm.arg(c, 1));
    let reply = match &v {
        Value::Str(_) => Some(Err(vm.display(&v))),
        Value::Obj(_) => {
            let all = vm.array_items(&v);
            let text = |i: usize| all.get(i).map(|v| vm.display(v)).unwrap_or_default();
            let flat: Vec<String> =
                all.get(4).map(|h| vm.array_items(h)).unwrap_or_default().iter().map(|v| vm.display(v)).collect();
            let kind = match text(5).as_str() {
                "cors" => Answered::Cors,
                "opaque" => Answered::Opaque,
                "opaqueredirect" => Answered::Redirect,
                _ => Answered::Basic,
            };
            Url::parse(&text(2)).ok().map(|url| {
                Ok(Fetched {
                    url,
                    redirected: all.get(3).is_some_and(Value::truthy),
                    status: if let Some(Value::Num(n)) = all.first() { *n as u16 } else { 0 },
                    status_text: text(1),
                    headers: flat.chunks_exact(2).map(|p| (p[0].to_ascii_lowercase(), p[1].clone())).collect(),
                    body: all.get(6).and_then(|b| bytes_of(vm, b)).unwrap_or_default(),
                    kind,
                })
            })
        }
        _ => None,
    };
    let w = world(vm);
    let hears = w.listened.contains("fetch");
    if let Some(d) = &mut w.duty {
        d.worker.fetches.store(hears, Ordering::Relaxed);
        (d.open, d.last) = (d.open.saturating_sub(1), Instant::now());
        w.engine.services.done(ticket, reply);
    }
    NOTHING
}

/// `(more or less)`: something else keeps the worker busy.
fn busy(vm: &mut Vm, c: Call) -> Res {
    let more = vm.arg(c, 0).truthy();
    if let Some(d) = &mut world(vm).duty {
        d.open = if more { d.open + 1 } else { d.open.saturating_sub(1) };
        d.last = Instant::now();
    }
    NOTHING
}

/// What there is right now, and the number of the own worker.
fn services(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let (e, url) = (w.engine.clone(), w.duty.as_ref().map_or(w.url.clone(), |d| d.worker.script.clone()));
    let own = w.duty.as_ref().map_or(Value::Null, |d| Value::Num(d.worker.id as f64));
    let seen = e.services.seen(&e, &url, Some(w.number));
    let seen = value_of(vm, seen);
    Ok(Value::Obj(vm.new_array(vec![seen, own])))
}

/// `(address, scope or null, module, callback)`
fn register(vm: &mut Vm, c: Call) -> Res {
    let (script, scope, module) = (arg_text(vm, c, 0)?, vm.arg(c, 1), vm.arg(c, 2).truthy());
    let scope = if scope.is_nullish() { None } else { Url::parse(&vm.display(&scope)).ok() };
    let Ok(script) = Url::parse(&script) else { return Err(vm.type_error("Invalid URL")) };
    let f = vm.arg(c, 3);
    let callback = vm.hold(f);
    let w = world(vm);
    let (engine, page) = (w.engine.clone(), w.url.clone());
    w.background(move |tx| {
        let told = tx.clone();
        let ok = move |id: u64| {
            let make: Make = Box::new(move |_| vec![Value::Num(id as f64)]);
            let _ = told.send(Msg::Done(callback, make));
        };
        if let Err((name, why)) = engine.services.register(&engine, &page, &script, scope.as_ref(), module, ok) {
            let make: Make = Box::new(move |_| vec![Value::Null, text_value(name), text_value(&why)]);
            let _ = tx.send(Msg::Done(callback, make));
        }
    });
    NOTHING
}

fn unregister(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0);
    let w = world(vm);
    Ok(Value::Bool(w.engine.services.unregister(&w.engine, &w.url, id)))
}

/// `(registration, callback)`
fn update(vm: &mut Vm, c: Call) -> Res {
    let (id, f) = (number(vm, c, 0), vm.arg(c, 1));
    let callback = vm.hold(f);
    let w = world(vm);
    let (engine, page) = (w.engine.clone(), w.url.clone());
    w.later(callback, move || {
        let why = engine.services.update(&engine, &page, Some(id)).err();
        Box::new(move |_| why.map(|(name, why)| vec![text_value(name), text_value(&why)]).unwrap_or_default())
    });
    NOTHING
}

/// `(worker, parcel)`
fn to_service(vm: &mut Vm, c: Call) -> Res {
    let (id, p) = (number(vm, c, 0), worker::parcel(vm, &vm.arg(c, 1)));
    let w = world(vm);
    w.engine.services.to_worker(&w.engine, &w.url, id, w.number, p);
    NOTHING
}

/// `(page, parcel)`
fn to_client(vm: &mut Vm, c: Call) -> Res {
    let (id, p) = (number(vm, c, 0), worker::parcel(vm, &vm.arg(c, 1)));
    let w = world(vm);
    if let Some(d) = &w.duty {
        w.engine.services.to_client(&w.engine, &d.worker, id, p);
    }
    NOTHING
}

/// Number, address, whether this worker controls it, and whether it is a page.
fn clients(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let Some(d) = &w.duty else { return NOTHING };
    let all = w.engine.services.clients(&w.engine, &d.worker);
    let mut out = Vec::new();
    for (id, url, controlled, page) in all {
        let one = vec![Value::Num(id as f64), text_value(&url), Value::Bool(controlled), Value::Bool(page)];
        out.push(Value::Obj(vm.new_array(one)));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn claim(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let ok = w.duty.as_ref().is_some_and(|d| w.engine.services.claim(&w.engine, &d.worker));
    if ok { NOTHING } else { Err(exception(vm, "InvalidStateError", "Only the active worker can claim clients.")) }
}

fn skip_waiting(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    if let Some(d) = &w.duty {
        d.worker.hurry.store(true, Ordering::Relaxed);
        w.engine.services.promote_soon(&w.engine, &d.worker.script);
    }
    NOTHING
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("crypt", 3, crypt),
    ("compileWasm", 3, compile),
    ("moduleBytes", 1, module_bytes),
    ("moduleFrom", 1, module_from),
    ("served", 2, served),
    ("busy", 1, busy),
    ("moduleBegan", 1, module_began),
    ("services", 0, services),
    ("registerService", 4, register),
    ("unregister", 1, unregister),
    ("updateService", 2, update),
    ("toService", 2, to_service),
    ("toClient", 2, to_client),
    ("clients", 0, clients),
    ("claim", 0, claim),
    ("skipWaiting", 0, skip_waiting),
];
