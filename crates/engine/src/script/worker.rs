//! Other threads of a page, and messages between threads.
//!
//! A worker is like a page without content: a thread with its own memory for
//! JavaScript. Values travel between them as bytes.

use super::nodes::{arg_text, text_value};
use super::{Msg, Output, Setup, World, load, report, start, world};
use crate::html;
use fastshark_js::clone;
use fastshark_js::object::{Kind, Native, Res};
use fastshark_js::realm::Proto;
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use url::Url;

const NOTHING: Res = Ok(Value::Undefined);
const MAX_WORKERS: usize = 64;
/// Messages for a port that nobody has taken yet.
const MAX_WAITING: usize = 10_000;

/// What a worker is told when it begins.
pub struct Origin {
    pub url: Url,
    pub name: String,
    pub module: bool,
    pub id: u64,
    pub(crate) parent: Sender<Msg>,
    /// The script, if the page made it itself.
    pub file: Option<Vec<u8>>,
}

/// Where a message belongs in the thread that gets it.
#[derive(Clone, Copy, Debug)]
pub enum To {
    /// From the page that started this worker.
    Me,
    /// From a worker, for its object here.
    Worker(u64),
    /// Something went wrong in a worker.
    Broken(u64),
    Port(u64),
    Channel(u64),
}

struct Port {
    other: u64,
    owner: Option<Sender<Msg>>,
    waiting: Vec<Vec<u8>>,
}

struct Channel {
    /// Site, origin and name.
    name: (String, String, String),
    id: u64,
    owner: Sender<Msg>,
}

/// Numbers cannot be guessed or made up by scripts: they only have objects.
#[derive(Default)]
struct Post {
    ports: HashMap<u64, Port>,
    channels: Vec<Channel>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// A number that no other thread of the process gets.
pub fn next_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn post() -> MutexGuard<'static, Post> {
    static POST: LazyLock<Mutex<Post>> = LazyLock::new(Mutex::default);
    POST.lock().unwrap_or_else(PoisonError::into_inner)
}

fn id(vm: &Vm, c: Call, i: usize) -> u64 {
    if let Value::Num(n) = vm.arg(c, i) { n as u64 } else { 0 }
}

fn num(id: u64) -> Value {
    Value::Num(id as f64)
}

fn bytes(vm: &Vm, c: Call, i: usize) -> Vec<u8> {
    super::host::bytes_of(vm, &vm.arg(c, i)).unwrap_or_default()
}

fn buffer(vm: &mut Vm, b: Vec<u8>) -> Value {
    Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(b)))
}

/// Arguments for the hook `received`.
pub fn arguments(vm: &mut Vm, to: To, bytes: Vec<u8>) -> [Value; 3] {
    let (kind, id) = match to {
        To::Me => ("me", 0),
        To::Worker(n) => ("worker", n),
        To::Broken(n) => ("broken", n),
        To::Port(n) => ("port", n),
        To::Channel(n) => ("channel", n),
    };
    [text_value(kind), num(id), buffer(vm, bytes)]
}

/// Loads and runs the script of a worker.
pub fn begin(vm: &mut Vm, o: &Origin) {
    if o.module {
        let hook = super::hook(vm, "importScript", &[text_value(o.url.as_str())]);
        if let Err(e) = hook {
            report(vm, e);
        }
        return;
    }
    let w = world(vm);
    let code = match &o.file {
        Some(f) => load::compile(o.url.as_str(), &String::from_utf8_lossy(f), false),
        None => load::external(&w.engine, &w.page.site, &w.url, &o.url, false),
    };
    run_script(vm, code).unwrap_or_else(|e| report(vm, e));
}

fn run_script(vm: &mut Vm, code: load::Loaded) -> Res<()> {
    match code {
        Ok(code) => {
            world(vm).loader.keep(code.clone());
            vm.enter(|vm| vm.run_code(&code)).map(drop)
        }
        Err(e) => Err(match e.strip_prefix("SyntaxError: ") {
            Some(e) => vm.syntax_error(e),
            None => vm.type_error(&format!("The script could not be loaded: {e}")),
        }),
    }
}

/// `(address, module, name)`: the number of the worker, or 0.
fn worker(vm: &mut Vm, c: Call) -> Res {
    let (address, module, name) = (arg_text(vm, c, 0)?, vm.arg(c, 1).truthy(), arg_text(vm, c, 2)?);
    let w = world(vm);
    let Ok(url) = Url::parse(&address) else { return Ok(num(0)) };
    let own = matches!(url.scheme(), "blob" | "data");
    if !own && url.origin() != w.url.origin() || w.workers.len() >= MAX_WORKERS {
        return Ok(num(0));
    }
    let file = w.file(&url).map(|(_, b)| b);
    if url.scheme() == "blob" && file.is_none() {
        return Ok(num(0));
    }
    let id = next_id();
    // Requests of a script without an address of its own count as the page's.
    let base = if own { w.url.clone() } else { url.clone() };
    let empty = Arc::new(html::parse(""));
    let page = Arc::new(w.page.changed(empty, (Vec::new(), Vec::new()), base.clone(), base.clone()));
    let setup = Setup {
        viewport: w.viewport,
        scale: w.scale,
        visible: true,
        url: base,
        referrer: None,
        history: 1,
        storage: w.storage.clone(),
        verify: false,
        worker: Some(Origin { url, name, module, id, parent: w.inbox.clone(), file }),
        files: w.files.clone(),
        kept: None,
    };
    let sink = w.sink.clone();
    let quiet = move |o: Output| {
        if let Output::Log { .. } = o {
            sink(o);
        }
    };
    let Some(s) = start(w.engine.clone(), page, setup, Arc::new(quiet)) else { return Ok(num(0)) };
    world(vm).workers.insert(id, s);
    Ok(num(id))
}

/// `(worker, bytes)`
fn to_worker(vm: &mut Vm, c: Call) -> Res {
    let (id, b) = (id(vm, c, 0), bytes(vm, c, 1));
    if let Some(s) = world(vm).workers.get(&id) {
        let _ = s.inbox.send(Msg::Packed(To::Me, b));
    }
    NOTHING
}

fn stop_worker(vm: &mut Vm, c: Call) -> Res {
    let id = id(vm, c, 0);
    world(vm).workers.remove(&id);
    NOTHING
}

/// `(bytes, is an error)`, from a worker.
fn to_parent(vm: &mut Vm, c: Call) -> Res {
    let (b, broken) = (bytes(vm, c, 0), vm.arg(c, 1).truthy());
    if let Some((id, parent)) = &world(vm).parent {
        let to = if broken { To::Broken(*id) } else { To::Worker(*id) };
        let _ = parent.send(Msg::Packed(to, b));
    }
    NOTHING
}

/// A worker has nothing more to do.
fn leave(vm: &mut Vm, _: Call) -> Res {
    world(vm).leaving = true;
    NOTHING
}

/// `importScripts` for one address.
fn import_now(vm: &mut Vm, c: Call) -> Res {
    let address = arg_text(vm, c, 0)?;
    let w = world(vm);
    let Ok(url) = Url::parse(&address) else { return Err(vm.syntax_error("Invalid URL")) };
    let code = match w.file(&url) {
        Some((_, f)) => load::compile(&address, &String::from_utf8_lossy(&f), false),
        None => load::external(&w.engine, &w.page.site, &w.url, &url, false),
    };
    vm.restart_clock();
    run_script(vm, code)?;
    NOTHING
}

// ---- Ports and channels ----

fn new_ports(vm: &mut Vm, _: Call) -> Res {
    let (a, b) = (next_id(), next_id());
    let mut p = post();
    p.ports.insert(a, Port { other: b, owner: None, waiting: Vec::new() });
    p.ports.insert(b, Port { other: a, owner: None, waiting: Vec::new() });
    drop(p);
    Ok(Value::Obj(vm.new_array(vec![num(a), num(b)])))
}

/// This thread gets what arrives at a port from now on.
fn take_port(vm: &mut Vm, c: Call) -> Res {
    let id = id(vm, c, 0);
    let inbox = world(vm).inbox.clone();
    if let Some(p) = post().ports.get_mut(&id) {
        for b in p.waiting.drain(..) {
            let _ = inbox.send(Msg::Packed(To::Port(id), b));
        }
        p.owner = Some(inbox);
    }
    NOTHING
}

/// The port is on its way to another thread.
fn leave_port(vm: &mut Vm, c: Call) -> Res {
    if let Some(p) = post().ports.get_mut(&id(vm, c, 0)) {
        p.owner = None;
    }
    NOTHING
}

fn close_port(vm: &mut Vm, c: Call) -> Res {
    let mut p = post();
    if let Some(gone) = p.ports.remove(&id(vm, c, 0)) {
        p.ports.remove(&gone.other);
    }
    NOTHING
}

fn send_port(vm: &mut Vm, c: Call) -> Res {
    let (id, b) = (id(vm, c, 0), bytes(vm, c, 1));
    let mut p = post();
    let Some(other) = p.ports.get(&id).map(|p| p.other) else { return NOTHING };
    if let Some(o) = p.ports.get_mut(&other) {
        match &o.owner {
            Some(s) => drop(s.send(Msg::Packed(To::Port(other), b))),
            None if o.waiting.len() < MAX_WAITING => o.waiting.push(b),
            None => {}
        }
    }
    NOTHING
}

fn open_channel(vm: &mut Vm, c: Call) -> Res {
    let name = arg_text(vm, c, 0)?;
    let w = world(vm);
    let id = next_id();
    let name = (w.page.site.partition.to_string(), w.url.origin().ascii_serialization(), name);
    post().channels.push(Channel { name, id, owner: w.inbox.clone() });
    Ok(num(id))
}

fn send_channel(vm: &mut Vm, c: Call) -> Res {
    let (id, b) = (id(vm, c, 0), bytes(vm, c, 1));
    let mut p = post();
    let Some(name) = p.channels.iter().find(|c| c.id == id).map(|c| c.name.clone()) else { return NOTHING };
    // Threads that ended are noticed here.
    p.channels
        .retain(|c| c.id == id || c.name != name || c.owner.send(Msg::Packed(To::Channel(c.id), b.clone())).is_ok());
    NOTHING
}

fn close_channel(vm: &mut Vm, c: Call) -> Res {
    let id = id(vm, c, 0);
    post().channels.retain(|c| c.id != id);
    NOTHING
}

// ---- Copies ----

/// `(value, about special objects)`
fn pack(vm: &mut Vm, c: Call) -> Res {
    let (v, special) = (vm.arg(c, 0), vm.arg(c, 1));
    let b = clone::write(vm, &v, &special)?;
    Ok(buffer(vm, b))
}

/// `(bytes, makes special objects)`
fn unpack(vm: &mut Vm, c: Call) -> Res {
    let (b, special) = (bytes(vm, c, 0), vm.arg(c, 1));
    match clone::read(vm, &b, &special)? {
        Some(v) => Ok(v),
        None => Err(super::nodes::exception(vm, "DataCloneError", "The data could not be read.")),
    }
}

/// Takes the content of an `ArrayBuffer` away.
fn detach(vm: &mut Vm, c: Call) -> Res {
    if let Some(o) = vm.arg(c, 0).as_obj()
        && let Kind::Buffer(b) = vm.heap.kind_mut(o)
    {
        *b = Vec::new();
    }
    NOTHING
}

impl World {
    /// Type and content of a file that a script made.
    pub(super) fn file(&self, url: &Url) -> Option<(String, Vec<u8>)> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner).get(url.as_str()).cloned()
    }
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("newWorker", 3, worker),
    ("toWorker", 2, to_worker),
    ("stopWorker", 1, stop_worker),
    ("toParent", 2, to_parent),
    ("leave", 0, leave),
    ("importNow", 1, import_now),
    ("newPorts", 0, new_ports),
    ("takePort", 1, take_port),
    ("leavePort", 1, leave_port),
    ("closePort", 1, close_port),
    ("sendPort", 2, send_port),
    ("openChannel", 1, open_channel),
    ("sendChannel", 2, send_channel),
    ("closeChannel", 1, close_channel),
    ("pack", 2, pack),
    ("unpack", 2, unpack),
    ("detach", 1, detach),
];
