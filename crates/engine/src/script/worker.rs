//! Other threads of a page, and messages between threads.
//!
//! A worker is like a page without content: a thread with its own memory for
//! JavaScript. Values travel between them as bytes.

use super::nodes::{arg_text, text_value};
use super::{Inbox, Msg, Output, Script, Setup, World, load, report, start, world};
use crate::fast::HashMap;
use crate::html;
use crate::rules::What;
use crate::services::Worker;
use fastshark_js::clone;
use fastshark_js::object::{Kind, Native, Res};
use fastshark_js::realm::Proto;
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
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
    /// Missing for a service worker, which belongs to nobody.
    pub(crate) parent: Option<Inbox>,
    pub(crate) service: Option<Arc<Worker>>,
    /// Set if several pages use it, who keep it alive.
    pub(crate) shared: Option<Weak<Shared>>,
    /// Frames per second if it makes sound, or else 0.
    pub sound: f32,
    /// The script, if the page made it itself.
    pub file: Option<Vec<u8>>,
}

impl Origin {
    pub fn service(w: Arc<Worker>) -> Origin {
        let file = (!w.module).then(|| w.text.as_bytes().to_vec());
        Origin {
            url: w.script.clone(),
            name: String::new(),
            module: w.module,
            id: w.id,
            parent: None,
            file,
            shared: None,
            sound: 0.0,
            service: Some(w),
        }
    }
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
    /// From a service worker, to a page.
    Service(u64),
    /// From a page, to a service worker.
    Client(u64),
    /// Another page uses this shared worker, and talks to it through the port
    /// that comes along.
    Connect,
    /// The script of a shared worker could not be started.
    Unstarted(u64),
}

/// A message: a value, and the ports that go along.
#[derive(Clone, Debug, Default)]
pub struct Parcel {
    pub bytes: Vec<u8>,
    pub ports: Vec<u64>,
}

enum Owner {
    Thread(Inbox),
    /// Another process has it, so the browser takes its messages.
    Outside,
}

struct Port {
    other: u64,
    owner: Option<Owner>,
    waiting: Vec<Parcel>,
}

/// Takes messages for ports in other processes, by the number of the port.
pub type Way = Box<dyn Fn(u64, Parcel) + Send + Sync>;

/// Set once by a process that has ports elsewhere.
pub static OUTSIDE: OnceLock<Way> = OnceLock::new();

struct Channel {
    /// Site, origin and name.
    name: (String, String, String),
    id: u64,
    owner: Inbox,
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

/// What `packed` in the prelude made: the bytes and the numbers of the ports.
pub fn parcel(vm: &Vm, v: &Value) -> Parcel {
    let all = vm.array_items(v);
    let ports = all.get(1).map(|p| vm.array_items(p)).unwrap_or_default();
    let number = |v: &Value| if let Value::Num(n) = v { Some(*n as u64) } else { None };
    Parcel {
        bytes: all.first().and_then(|b| super::host::bytes_of(vm, b)).unwrap_or_default(),
        ports: ports.iter().filter_map(number).collect(),
    }
}

/// The same for a script that receives it.
pub fn unparcel(vm: &mut Vm, p: Parcel) -> Value {
    let ports = p.ports.iter().map(|n| num(*n)).collect();
    let ports = Value::Obj(vm.new_array(ports));
    let bytes = buffer(vm, p.bytes);
    Value::Obj(vm.new_array(vec![bytes, ports]))
}

pub fn buffer(vm: &mut Vm, b: Vec<u8>) -> Value {
    Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(b.into())))
}

/// Arguments for the hook `received`.
pub fn arguments(vm: &mut Vm, to: To, parcel: Parcel) -> [Value; 3] {
    let (kind, id) = match to {
        To::Me => ("me", 0),
        To::Worker(n) => ("worker", n),
        To::Broken(n) => ("broken", n),
        To::Port(n) => ("port", n),
        To::Channel(n) => ("channel", n),
        To::Service(n) => ("service", n),
        To::Client(n) => ("client", n),
        To::Connect => ("connect", 0),
        To::Unstarted(n) => ("unstarted", n),
    };
    [text_value(kind), num(id), unparcel(vm, parcel)]
}

/// Loads and runs the script of a worker.
pub fn begin(vm: &mut Vm, o: &Origin) {
    if o.module {
        let hook = super::hook(vm, "importScript", &[text_value(o.url.as_str())]);
        if let Err(e) = hook {
            failed(vm);
            report(vm, e);
        }
        return;
    }
    let w = world(vm);
    let code = match &o.file {
        Some(f) => load::compile(o.url.as_str(), &String::from_utf8_lossy(f), false),
        None => load::external(&w.engine, &w.page.site, &w.url, &o.url, false),
    };
    if let Err(e) = run_script(vm, code) {
        failed(vm);
        report(vm, e);
    }
    super::service::began(vm);
}

fn failed(vm: &mut Vm) {
    if let Some(s) = world(vm).shared.as_ref().and_then(Weak::upgrade) {
        s.end(true);
    }
    if let Some(d) = &mut world(vm).duty {
        d.failed = true;
    }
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

/// A worker for all pages of an origin that ask for it. It ends with the last
/// of them.
pub struct Shared {
    /// Site, origin, address and name.
    key: [String; 4],
    module: bool,
    script: OnceLock<Script>,
    /// The pages, with their numbers for it.
    clients: Mutex<Vec<(Inbox, u64)>>,
}

fn all_shared() -> MutexGuard<'static, Vec<Weak<Shared>>> {
    static ALL: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Nobody new gets it from now on.
    fn end(&self, is_broken: bool) {
        all_shared().retain(|w| w.upgrade().is_some_and(|s| !std::ptr::eq(&*s, self)));
        if is_broken {
            for (page, id) in self.clients.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
                let _ = page.send(Msg::Packed(To::Unstarted(id), Parcel::default()));
            }
        }
    }
}

/// `(address, module, name, port)`: the number of the worker for this page, 0
/// if there is none, or -1 if it is there with another type.
fn shared_worker(vm: &mut Vm, c: Call) -> Res {
    let (address, module, name) = (arg_text(vm, c, 0)?, vm.arg(c, 1).truthy(), arg_text(vm, c, 2)?);
    let port = id(vm, c, 3);
    let w = world(vm);
    let key = [w.page.site.partition.to_string(), w.url.origin().ascii_serialization(), address.clone(), name.clone()];
    let mut all = all_shared();
    all.retain(|s| s.strong_count() > 0);
    let old = all.iter().filter_map(Weak::upgrade).find(|s| s.key == key);
    let shared = match old {
        Some(s) if s.module != module => return Ok(Value::Num(-1.0)),
        Some(s) => s,
        None => {
            let new = Shared { key, module, script: OnceLock::new(), clients: Mutex::default() };
            let new = Arc::new(new);
            let Some(s) = begin_worker(w, &address, module, name, next_id(), Some(Arc::downgrade(&new)), 0.0) else {
                return Ok(num(0));
            };
            let _ = new.script.set(s);
            all.push(Arc::downgrade(&new));
            new
        }
    };
    drop(all);
    let id = next_id();
    shared.clients.lock().unwrap_or_else(PoisonError::into_inner).push((w.inbox.clone(), id));
    if let Some(s) = shared.script.get() {
        let _ = s.inbox.send(Msg::Packed(To::Connect, Parcel { bytes: Vec::new(), ports: vec![port] }));
    }
    w.shared_workers.push(shared);
    Ok(num(id))
}

/// `(address, module, name)`: the number of the worker, or 0.
fn worker(vm: &mut Vm, c: Call) -> Res {
    let (address, module, name) = (arg_text(vm, c, 0)?, vm.arg(c, 1).truthy(), arg_text(vm, c, 2)?);
    let id = next_id();
    let Some(s) = begin_worker(world(vm), &address, module, name, id, None, 0.0) else { return Ok(num(0)) };
    world(vm).workers.insert(id, s);
    Ok(num(id))
}

/// `(frames per second)`: a thread for scripts that make sound. They come later.
fn sound_worker(vm: &mut Vm, c: Call) -> Res {
    let Value::Num(rate) = vm.arg(c, 0) else { return Ok(num(0)) };
    let (id, w) = (next_id(), world(vm));
    let address = "data:text/javascript,";
    let Some(s) = begin_worker(w, address, false, String::new(), id, None, rate as f32) else { return Ok(num(0)) };
    w.workers.insert(id, s);
    Ok(num(id))
}

fn begin_worker(
    w: &World,
    address: &str,
    module: bool,
    name: String,
    id: u64,
    shared: Option<Weak<Shared>>,
    sound: f32,
) -> Option<Script> {
    let url = Url::parse(address).ok()?;
    let own = matches!(url.scheme(), "blob" | "data");
    if !own && url.origin() != w.url.origin() || w.workers.len() + w.shared_workers.len() >= MAX_WORKERS {
        return None;
    }
    let file = if sound > 0.0 { Some(Vec::new()) } else { w.file(&url).map(|(_, b)| b) };
    if url.scheme() == "blob" && file.is_none() {
        return None;
    }
    if sound == 0.0 && !w.page.rules.allows(What::Worker, &url) {
        return None;
    }
    // Requests of a script without an address of its own count as the page's.
    let base = if own { w.url.clone() } else { url.clone() };
    let empty = Arc::new(html::parse(""));
    let mut page = w.page.changed(empty, (Vec::new(), Vec::new()), base.clone(), base.clone());
    page.rules = Arc::new(if own { w.page.rules.handed_on() } else { Default::default() });
    let page = Arc::new(page);
    let setup = Setup {
        tab: w.tab,
        viewport: w.viewport,
        scale: w.scale,
        // A shared one has other pages as well.
        visible: w.visible || shared.is_some(),
        url: base,
        referrer: None,
        history: 1.into(),
        storage: w.storage.clone(),
        verify: false,
        worker: Some(Origin {
            url,
            name,
            module,
            id,
            parent: shared.is_none().then(|| w.inbox.clone()),
            file,
            sound,
            shared,
            service: None,
        }),
        files: w.files.clone(),
        kept: None,
        around: None,
        opener: None,
    };
    let sink = w.sink.clone();
    let quiet = move |o: Output| {
        if let Output::Log { .. } = o {
            sink(o);
        }
    };
    start(w.engine.clone(), page, setup, Arc::new(quiet))
}

/// `(worker, bytes)`
fn to_worker(vm: &mut Vm, c: Call) -> Res {
    let (id, b) = (id(vm, c, 0), parcel(vm, &vm.arg(c, 1)));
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
    let (b, broken) = (parcel(vm, &vm.arg(c, 0)), vm.arg(c, 1).truthy());
    if let Some((id, parent)) = &world(vm).parent {
        let to = if broken { To::Broken(*id) } else { To::Worker(*id) };
        let _ = parent.send(Msg::Packed(to, b));
    }
    NOTHING
}

/// A worker has nothing more to do.
fn leave(vm: &mut Vm, _: Call) -> Res {
    world(vm).leaving = true;
    if let Some(s) = world(vm).shared.as_ref().and_then(Weak::upgrade) {
        s.end(false);
    }
    NOTHING
}

/// `importScripts` for one address.
fn import_now(vm: &mut Vm, c: Call) -> Res {
    let address = arg_text(vm, c, 0)?;
    let w = world(vm);
    let Ok(url) = Url::parse(&address) else { return Err(vm.syntax_error("Invalid URL")) };
    let code = match (w.file(&url), &w.duty) {
        (Some((_, f)), _) => load::compile(&address, &String::from_utf8_lossy(&f), false),
        // Kept with the worker, which has to start without a network.
        (None, Some(d)) => match d.worker.fetch_import(&w.engine, &w.page.site, &url) {
            Ok(t) => load::compile(&address, &t, false),
            Err(e) => Err(e),
        },
        (None, None) => load::external(&w.engine, &w.page.site, &w.url, &url, false),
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
        p.owner = Some(Owner::Thread(inbox));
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
    let (id, b) = (id(vm, c, 0), parcel(vm, &vm.arg(c, 1)));
    let mut p = post();
    if let Some(other) = p.ports.get(&id).map(|p| p.other) {
        p.deliver(other, b);
    }
    NOTHING
}

impl Post {
    fn deliver(&mut self, to: u64, b: Parcel) {
        let Some(o) = self.ports.get_mut(&to) else { return };
        match &o.owner {
            Some(Owner::Thread(s)) => drop(s.send(Msg::Packed(To::Port(to), b))),
            Some(Owner::Outside) => {
                self.leave(&b.ports);
                if let Some(way) = OUTSIDE.get() {
                    way(to, b);
                }
            }
            None if o.waiting.len() < MAX_WAITING => o.waiting.push(b),
            None => {}
        }
    }

    /// These ports are on their way to another process.
    fn leave(&mut self, ports: &[u64]) {
        for id in ports {
            let Some(p) = self.ports.get_mut(id) else { continue };
            p.owner = Some(Owner::Outside);
            for b in std::mem::take(&mut p.waiting) {
                self.deliver(*id, b);
            }
        }
    }
}

/// Hands ports over to the browser, before the message that they go with.
pub fn ports_leave(ports: &[u64]) {
    post().leave(ports);
}

/// Ports that came from another process, by the numbers that the browser gave
/// them. Returns the numbers of their ends here.
pub fn ports_arrive(ports: &[u64]) -> Vec<u64> {
    let mut p = post();
    let mut own = Vec::new();
    for far in ports {
        if p.ports.contains_key(far) {
            continue;
        }
        let near = next_id();
        p.ports.insert(*far, Port { other: near, owner: Some(Owner::Outside), waiting: Vec::new() });
        p.ports.insert(near, Port { other: *far, owner: None, waiting: Vec::new() });
        own.push(near);
    }
    own
}

/// Something that was sent to a port from another process.
pub fn from_outside(port: u64, mut b: Parcel) {
    b.ports = ports_arrive(&b.ports);
    let mut p = post();
    // Only those that were given away can be meant.
    let other = p.ports.get(&port).filter(|p| matches!(p.owner, Some(Owner::Outside))).map(|p| p.other);
    if let Some(other) = other {
        p.deliver(other, b);
    }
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
    let (id, b) = (id(vm, c, 0), parcel(vm, &vm.arg(c, 1)));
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
    if let Some(o) = vm.arg(c, 0).as_obj() {
        if vm.is_fixed_buffer(o) {
            return Err(vm.type_error("The memory of a WebAssembly module cannot be transferred"));
        }
        vm.detach(o);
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
    ("newSoundWorker", 1, sound_worker),
    ("newSharedWorker", 4, shared_worker),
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
