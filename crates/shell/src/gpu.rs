//! WebGL with the graphics card, in a process of its own for each site, as for
//! films (see `film.rs`): the driver is large and was not written for hostile
//! pages. The site sends what its pages want, the machine in that process looks
//! at all of it (see `gl/machine` in the engine), and pictures come back in
//! memory that both see.

use crate::os::{self, Role};
use crate::wire;
use crate::wire::Blob;
use fastshark_engine::gl::{self, Answer, Given, Info, Tell, Wish};
use std::collections::{HashMap, VecDeque};
use std::io::BufReader;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Pictures of a context that are on their way at the same time.
const SLOTS: usize = 3;
/// Contexts of one site.
const MOST: usize = 32;
/// The process ends when there was no context for so long.
const REST: Duration = Duration::from_secs(20);
/// It is not started again after so many mistakes.
const MAX_FAILURES: u32 = 4;
/// Bytes of the largest picture.
const MAX_PICTURE: usize = 512 << 20;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

wire!(struct Given { alpha, depth, stencil, antialias, preserve });
wire!(struct Info { extensions, card, colors, samples });
wire!(struct Known { numbers, text, bytes });

/// [`Answer`] on its way.
#[derive(Debug)]
pub struct Known {
    numbers: Vec<u64>,
    text: String,
    bytes: Blob,
}

/// What a site wants.
#[derive(Debug)]
pub enum Action {
    Open {
        second: bool,
        given: Given,
        width: u32,
        height: u32,
    },
    Calls(Blob),
    /// The last call wants an answer.
    Ask(Blob),
    Show(bool),
    /// The picture in this slot has been copied.
    Free(u8),
}
wire!(enum Action { Open { second, given, width, height }, Calls(b), Ask(b), Show(keep), Free(slot) });

#[derive(Debug)]
pub enum Event {
    Ready(Info),
    Answer(Option<Known>),
    /// New memory for pictures, of so many bytes for each.
    Room {
        handle: u64,
        size: usize,
    },
    Picture {
        slot: u8,
        width: u32,
        height: u32,
    },
    Lost(String),
}
wire!(enum Event { Ready(info), Answer(a), Room { handle, size }, Picture { slot, width, height }, Lost(why) });

#[derive(Debug)]
enum ToGpu {
    Do(u64, Action),
    Room { id: u64, handle: u64, size: usize },
    Close(u64),
}
wire!(enum ToGpu { Do(id, action), Room { id, handle, size }, Close(id) });

#[derive(Debug)]
enum FromGpu {
    Confined(bool),
    Said(u64, Event),
    /// Pictures have so many bytes from now on.
    Want(u64, usize),
}
wire!(
    enum FromGpu {
        Confined(yes),
        Said(id, event),
        Want(id, size),
    }
);

/// Whether pages may use the card: `FASTSHARK_GL=0` switches it off.
pub fn is_on() -> bool {
    std::env::var_os("FASTSHARK_GL").is_none_or(|v| v != "0")
}

// ---- In the browser ----

type Say = Box<dyn Fn(u64, Event) + Send + Sync>;
type Share = Box<dyn Fn(&os::Memory, &mut dyn FnMut(u64)) + Send + Sync>;

struct Context {
    /// To begin again behind other walls.
    open: (bool, Given, u32, u32),
    is_ready: bool,
    room: Option<os::Memory>,
    size: usize,
    /// Slots that the site has not copied yet.
    full: [bool; SLOTS],
}

struct Process {
    number: u32,
    way: u8,
    name: String,
    child: os::Child,
    out: Sender<ToGpu>,
}

#[derive(Default)]
struct State {
    process: Option<Process>,
    started: u32,
    failures: u32,
    contexts: HashMap<u64, Context>,
    ends: u64,
}

/// Walls around the process, the best ones first. Some drivers want to know
/// more of the machine than others.
const WAYS: u8 = if cfg!(windows) { 3 } else { 1 };
/// Those that worked the last time.
static WAY: AtomicU8 = AtomicU8::new(0);
/// None has worked, so nobody tries again.
static HOPELESS: AtomicBool = AtomicBool::new(false);

/// The contexts of one site.
pub struct Desk {
    state: Mutex<State>,
    say: Say,
    share: Share,
}

impl Desk {
    pub fn new(say: Say, share: Share) -> Arc<Desk> {
        Arc::new(Desk { state: Mutex::default(), say, share })
    }

    /// The process, and what does the work there.
    pub fn at_work(&self) -> Option<(u32, String)> {
        lock(&self.state).process.as_ref().map(|p| (p.child.id(), p.name.clone()))
    }

    /// Something that a site asks for. Without an action, the context is over.
    pub fn act(self: &Arc<Desk>, id: u64, action: Option<Action>) {
        let mut s = lock(&self.state);
        let Some(action) = action else {
            self.close(&mut s, id);
            return;
        };
        if let Action::Open { second, given, width, height } = action {
            let is_fine = !s.contexts.contains_key(&id) && s.contexts.len() < MOST && s.failures < MAX_FAILURES;
            let is_fine = is_fine && !HOPELESS.load(Ordering::Relaxed);
            if is_fine {
                let open = (second, given, width, height);
                s.contexts.insert(id, Context { open, is_ready: false, room: None, size: 0, full: [false; SLOTS] });
                let way = s.process.as_ref().map_or(WAY.load(Ordering::Relaxed), |p| p.way);
                if self.begin(&mut s, id, way) {
                    return;
                }
                s.contexts.remove(&id);
            }
            return (self.say)(id, Event::Lost(String::new()));
        }
        let Some(c) = s.contexts.get_mut(&id) else { return };
        if let Action::Free(i) = action
            && !c.full.get_mut(usize::from(i)).is_some_and(std::mem::take)
        {
            return;
        }
        if let Some(p) = &s.process {
            let _ = p.out.send(ToGpu::Do(id, action));
        }
    }

    /// Opens a context behind these walls, or behind the next ones.
    fn begin(self: &Arc<Desk>, s: &mut State, id: u64, from: u8) -> bool {
        let Some(c) = s.contexts.get(&id) else { return false };
        let (second, given, width, height) = c.open;
        for way in from..WAYS {
            if s.process.as_ref().is_none_or(|p| p.way != way) {
                s.started += 1;
                s.process = None;
                s.process = self.start(s.started, way);
            }
            let open = Action::Open { second, given, width, height };
            if s.process.as_ref().is_some_and(|p| p.out.send(ToGpu::Do(id, open)).is_ok()) {
                return true;
            }
        }
        false
    }

    /// Tries the next walls if nothing has worked yet.
    fn again(self: &Arc<Desk>, s: &mut State, id: u64, way: u8) -> bool {
        let is_new = s.contexts.values().all(|c| !c.is_ready) && s.contexts.len() == 1;
        let done = is_new && way + 1 < WAYS && self.begin(s, id, way + 1);
        if is_new && !done && way + 1 >= WAYS {
            HOPELESS.store(true, Ordering::Relaxed);
        }
        done
    }

    fn close(self: &Arc<Desk>, s: &mut State, id: u64) {
        if s.contexts.remove(&id).is_none() {
            return;
        }
        if let Some(p) = &s.process {
            let _ = p.out.send(ToGpu::Close(id));
        }
        if !s.contexts.is_empty() {
            return;
        }
        s.ends += 1;
        let (desk, ends) = (Arc::downgrade(self), s.ends);
        let wait = move || {
            std::thread::sleep(REST);
            if let Some(d) = desk.upgrade() {
                let mut s = lock(&d.state);
                if s.ends == ends && s.contexts.is_empty() {
                    s.process = None;
                }
            }
        };
        let _ = std::thread::Builder::new().name("gpu-rest".into()).stack_size(64 << 10).spawn(wait);
    }

    fn start(self: &Arc<Desk>, number: u32, way: u8) -> Option<Process> {
        let program = crate::sites::program().ok()?;
        let (child, from, mut to) = os::spawn(&program, Role::Gpu(way))
            .inspect_err(|e| eprintln!("fastshark: a rajzolás folyamata nem indítható el: {e}"))
            .ok()?;
        let (out, messages) = channel::<ToGpu>();
        let write = move || {
            for m in messages {
                if wire::write(&mut to, &m).is_err() {
                    return;
                }
            }
        };
        let thread = |name: &str| std::thread::Builder::new().name(name.into()).stack_size(256 << 10);
        thread("gpu-out").spawn(write).ok()?;
        let desk = Arc::downgrade(self);
        let read = move || {
            let mut from = BufReader::with_capacity(64 << 10, from);
            while let Ok(m) = wire::read_up_to::<FromGpu>(&mut from, crate::sites::MAX_MESSAGE) {
                let Some(d) = desk.upgrade() else { return };
                match m {
                    FromGpu::Confined(_) => {}
                    FromGpu::Said(id, e) => d.heard(number, id, e),
                    FromGpu::Want(id, size) => d.make_room(number, id, size),
                }
            }
            if let Some(d) = desk.upgrade() {
                d.gone(number);
            }
        };
        thread("gpu-in").spawn(read).ok()?;
        Some(Process { number, way, name: String::new(), child, out })
    }

    fn make_room(&self, number: u32, id: u64, size: usize) {
        let mut s = lock(&self.state);
        let s = &mut *s;
        let Some(p) = s.process.as_ref().filter(|p| p.number == number) else { return };
        let Some(c) = s.contexts.get_mut(&id).filter(|_| (1..=MAX_PICTURE).contains(&size)) else { return };
        let Some(memory) = os::Memory::both(size * SLOTS) else { return };
        // The site hears of it first, so it knows it when a picture is there.
        (self.share)(&memory, &mut |handle| (self.say)(id, Event::Room { handle, size }));
        if let Some(handle) = p.child.share(&memory) {
            let _ = p.out.send(ToGpu::Room { id, handle, size });
        }
        (c.room, c.size, c.full) = (Some(memory), size, [false; SLOTS]);
    }

    fn heard(self: &Arc<Desk>, number: u32, id: u64, e: Event) {
        let mut s = lock(&self.state);
        let Some(p) = s.process.as_mut().filter(|p| p.number == number) else { return };
        let way = p.way;
        if let Event::Ready(i) = &e {
            p.name = i.card[1].chars().filter(|c| !c.is_control()).take(80).collect();
            WAY.store(way, Ordering::Relaxed);
        }
        let Some(c) = s.contexts.get_mut(&id) else { return };
        let is_fine = match &e {
            Event::Ready(_) => !std::mem::replace(&mut c.is_ready, true),
            Event::Answer(_) => c.is_ready,
            Event::Room { .. } => false,
            Event::Picture { slot, width, height } => {
                let size = (*width as usize).saturating_mul(*height as usize).saturating_mul(4);
                let is_free = c.full.get_mut(usize::from(*slot)).is_some_and(|f| !std::mem::replace(f, true));
                is_free && size <= c.size
            }
            Event::Lost(_) => {
                if !c.is_ready && self.again(&mut s, id, way) {
                    return;
                }
                self.close(&mut s, id);
                true
            }
        };
        if is_fine {
            (self.say)(id, e);
        } else {
            self.close(&mut s, id);
            (self.say)(id, Event::Lost(String::new()));
        }
    }

    /// The process has ended, and nobody asked it to.
    fn gone(self: &Arc<Desk>, number: u32) {
        let mut s = lock(&self.state);
        let Some(p) = s.process.take_if(|p| p.number == number) else { return };
        if let [id] = s.contexts.keys().copied().collect::<Vec<_>>()[..]
            && self.again(&mut s, id, p.way)
        {
            return;
        }
        s.failures += 1;
        for (id, _) in s.contexts.drain() {
            (self.say)(id, Event::Lost(String::new()));
        }
    }
}

/// Tries all walls and tells what draws behind them, for the page about videos.
pub fn report() -> Vec<String> {
    let one = |way: u8| -> Option<Result<Info, String>> {
        let (mut child, mut from, mut to) = os::spawn(&crate::sites::program().ok()?, Role::Gpu(way)).ok()?;
        let given = Given { alpha: true, depth: true, antialias: true, ..Given::default() };
        wire::write(&mut to, &ToGpu::Do(1, Action::Open { second: true, given, width: 64, height: 64 })).ok()?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            while let Ok(m) = wire::read_up_to::<FromGpu>(&mut from, 1 << 20) {
                match m {
                    FromGpu::Said(_, Event::Ready(i)) => return tx.send(Ok(i)),
                    FromGpu::Said(_, Event::Lost(why)) => return tx.send(Err(why)),
                    _ => {}
                }
            }
            tx.send(Err("a folyamat leállt".into()))
        });
        let r = rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Err("nem válaszol".into()));
        child.kill();
        Some(r)
    };
    let names = ["elzárva", "enyhébben elzárva", "gyengébben elzárva"];
    let mut out = Vec::new();
    for way in 0..WAYS {
        let name = names[usize::from(way)];
        out.push(match one(way) {
            Some(Ok(i)) => format!("  {name}: {} – {}", i.card[1], i.card[2]),
            Some(Err(why)) => format!("  {name}: nem megy ({why})"),
            None => format!("  {name}: a folyamat nem indul"),
        });
        if out.last().is_some_and(|l| l.contains('–')) {
            break;
        }
    }
    out
}

// ---- In the process of a site ----

/// Memory for pictures, as the site can see it.
pub fn room(handle: u64, size: usize) -> Option<os::Memory> {
    os::Memory::open(handle, size.checked_mul(SLOTS)?)
}

/// What the thread of a context hears, with memory already opened.
pub enum Heard {
    Room(Option<os::Memory>, usize),
    Event(Event),
}

/// Listens for a context and hands on what comes.
pub fn listen(events: &Receiver<Heard>, tell: &Tell, free: &dyn Fn(u8)) {
    let mut room: (Option<os::Memory>, usize) = (None, 0);
    for e in events {
        tell(match e {
            Heard::Room(m, size) => {
                room = (m, size);
                continue;
            }
            Heard::Event(Event::Ready(i)) => gl::Event::Ready(i),
            Heard::Event(Event::Answer(a)) => gl::Event::Answer(a.map(|k| Answer {
                numbers: k.numbers.into_iter().map(f64::from_bits).collect(),
                text: k.text,
                bytes: k.bytes.0,
            })),
            Heard::Event(Event::Picture { slot, width, height }) => {
                let count = width as usize * height as usize * 4;
                let mut bytes = Vec::new();
                if let Some(m) = room.0.as_ref().filter(|_| count <= room.1 && usize::from(slot) < SLOTS) {
                    m.read_bytes(usize::from(slot) * room.1, &mut bytes, count);
                }
                free(slot);
                gl::Event::Picture(width, height, bytes)
            }
            Heard::Event(Event::Lost(why)) => gl::Event::Lost(why),
            Heard::Event(Event::Room { .. }) => continue,
        });
    }
}

/// A wish on its way to the browser.
pub fn action(w: Wish) -> Action {
    match w {
        Wish::Calls(c) => Action::Calls(Blob(c)),
        Wish::Ask(c) => Action::Ask(Blob(c)),
        Wish::Show(keep) => Action::Show(keep),
    }
}

// ---- In the process with the card ----

enum Job {
    Wish(Wish),
    Room(Option<os::Memory>, usize),
    Free(u8),
}

/// One context: a thread of its own.
struct Work {
    id: u64,
    jobs: Receiver<Job>,
    late: VecDeque<Wish>,
    room: Option<os::Memory>,
    size: usize,
    free: Vec<u8>,
    out: Arc<Mutex<os::Writer>>,
}

impl Work {
    fn send(&self, m: &FromGpu) {
        if wire::write(&mut *lock(&self.out), m).is_err() {
            std::process::exit(0);
        }
    }

    fn say(&self, e: Event) {
        self.send(&FromGpu::Said(self.id, e));
    }

    /// Takes what is not for the machine. `false`: there is nobody any more.
    fn wait(&mut self) -> bool {
        match self.jobs.recv() {
            Ok(j) => {
                self.take(j);
                true
            }
            Err(_) => false,
        }
    }

    fn take(&mut self, j: Job) {
        match j {
            Job::Wish(w) => self.late.push_back(w),
            Job::Room(m, size) => (self.room, self.size, self.free) = (m, size, (0..SLOTS as u8).collect()),
            Job::Free(s) if usize::from(s) < SLOTS && !self.free.contains(&s) => self.free.push(s),
            Job::Free(_) => {}
        }
    }

    fn show(&mut self, width: u32, height: u32, bytes: &[u8]) {
        if self.size < bytes.len() {
            (self.room, self.size) = (None, 0);
            self.send(&FromGpu::Want(self.id, bytes.len()));
            while self.size < bytes.len() {
                if !self.wait() {
                    return;
                }
            }
        }
        let slot = loop {
            if let Some(s) = self.free.pop() {
                break s;
            }
            if !self.wait() {
                return;
            }
        };
        if let Some(m) = &mut self.room {
            m.write_bytes(usize::from(slot) * self.size, bytes);
        }
        self.say(Event::Picture { slot, width, height });
    }

    fn run(mut self, second: bool, given: Given, size: (u32, u32)) {
        let mut m = match gl::Machine::open(second, given, size) {
            Ok((m, info)) => {
                self.say(Event::Ready(info));
                m
            }
            Err(why) => return self.say(Event::Lost(why)),
        };
        loop {
            while let Ok(j) = self.jobs.try_recv() {
                self.take(j);
            }
            let wish = match self.late.pop_front() {
                Some(w) => Some(w),
                // A picture on its way needs somebody to look after it.
                None if m.is_waiting() => match self.jobs.recv_timeout(Duration::from_micros(300)) {
                    Ok(j) => {
                        self.take(j);
                        continue;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(_) => return,
                },
                None => {
                    if !self.wait() {
                        return;
                    }
                    continue;
                }
            };
            let mut shown = Vec::new();
            let mut show = |w, h, bytes| shown.push((w, h, bytes));
            match wish {
                Some(Wish::Calls(c)) => drop(m.run(&c)),
                Some(Wish::Ask(c)) => {
                    let known = |a: Answer| Known {
                        numbers: a.numbers.into_iter().map(f64::to_bits).collect(),
                        text: a.text,
                        bytes: Blob(a.bytes),
                    };
                    self.say(Event::Answer(m.run(&c).map(known)));
                }
                Some(Wish::Show(keep)) => m.show(keep, &mut show),
                None => {}
            }
            m.arrived(0, &mut show);
            for (w, h, bytes) in shown {
                self.show(w, h, &bytes);
            }
        }
    }
}

pub fn main() -> ExitCode {
    let Ok((from, to)) = os::pipes() else { return ExitCode::FAILURE };
    let out = Arc::new(Mutex::new(to));
    if wire::write(&mut *lock(&out), &FromGpu::Confined(os::confine())).is_err() {
        return ExitCode::FAILURE;
    }
    let mut from = BufReader::with_capacity(64 << 10, from);
    let mut contexts: HashMap<u64, Sender<Job>> = HashMap::new();
    while let Ok(m) = wire::read::<ToGpu>(&mut from) {
        let (id, job) = match m {
            ToGpu::Do(id, Action::Open { second, given, width, height }) => {
                let (tx, jobs) = channel();
                let line = out.clone();
                let w =
                    Work { id, jobs, late: VecDeque::new(), room: None, size: 0, free: Vec::new(), out: out.clone() };
                let work = move || {
                    let run = std::panic::AssertUnwindSafe(|| w.run(second, given, (width, height)));
                    if std::panic::catch_unwind(run).is_err() {
                        let lost = Event::Lost("összeomlott".into());
                        let _ = wire::write(&mut *lock(&line), &FromGpu::Said(id, lost));
                    }
                };
                if std::thread::Builder::new().name("gl".into()).stack_size(4 << 20).spawn(work).is_err() {
                    return ExitCode::FAILURE;
                }
                contexts.insert(id, tx);
                continue;
            }
            ToGpu::Do(id, a) => match a {
                Action::Calls(c) => (id, Job::Wish(Wish::Calls(c.0))),
                Action::Ask(c) => (id, Job::Wish(Wish::Ask(c.0))),
                Action::Show(keep) => (id, Job::Wish(Wish::Show(keep))),
                Action::Free(s) => (id, Job::Free(s)),
                Action::Open { .. } => continue,
            },
            ToGpu::Room { id, handle, size } => (id, Job::Room(os::Memory::open(handle, size * SLOTS), size)),
            ToGpu::Close(id) => {
                contexts.remove(&id);
                continue;
            }
        };
        if let Some(c) = contexts.get(&id) {
            let _ = c.send(job);
        }
    }
    ExitCode::SUCCESS
}
