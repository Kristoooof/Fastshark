//! Films with the help of the graphics card. Its driver is large, was not
//! written for hostile files and needs more rights than a site may have, so it
//! only runs in a process of its own: one for each site that shows a film.
//!
//! The site sends samples to the browser, which hands them on. Pictures come
//! back in memory that all three see. Neither the site nor that process is
//! trusted: what one says is checked before the other hears it, and memory only
//! ever holds the pictures of one film of one site.

use crate::os::{self, Role};
use crate::wire;
use crate::wire::Blob;
use fastshark_engine::media::codec::{MAX_PIXELS, NalText, Picture};
use fastshark_engine::media::encode::{Packet, Planes, VideoEncoder};
use fastshark_engine::media::{Broken, Codec, hard};
use std::collections::{HashMap, VecDeque};
use std::io::BufReader;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Pictures of a film that are on their way at the same time.
const SLOTS: usize = 3;
/// Films of one site at the same time.
const MAX_FILMS: usize = 8;
/// Longest sample, or packet of an encoder.
const MAX_SAMPLE: usize = 16 << 20;
/// Samples that nobody has worked on yet.
const MAX_WAITING: usize = 16;
/// The process ends when there was no film for so long.
const REST: Duration = Duration::from_secs(20);
/// It is not started again after so many mistakes.
const MAX_FAILURES: u32 = 3;
/// A site does not wait longer than this for an answer.
const PATIENCE: Duration = Duration::from_secs(4);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a site wants.
#[derive(Debug)]
pub enum Action {
    /// See [`number`] for the codec.
    Open {
        codec: u8,
        width: u32,
        height: u32,
    },
    /// The other way round: pictures become a film. `bits` per second.
    Make {
        codec: u8,
        width: u32,
        height: u32,
        bits: u32,
        pictures: u32,
    },
    /// The next picture to encode is in this slot.
    Picture {
        slot: u8,
        pts: i64,
        key: bool,
    },
    Sample {
        pts: i64,
        data: Blob,
    },
    /// The picture in this slot has been copied.
    Free(u8),
    /// All pictures that are still in there.
    Drain,
    Reset,
}
wire!(enum Action { Open { codec, width, height }, Make { codec, width, height, bits, pictures }, Picture { slot, pts, key }, Sample { pts, data }, Free(s), Drain, Reset });

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The memory as the site can open it, and who does the work.
    Ready {
        handle: u64,
        name: String,
    },
    /// With the reason.
    Refused(String),
    Picture {
        slot: u8,
        pts: i64,
        width: u32,
        height: u32,
    },
    /// From an encoder.
    Packet {
        pts: i64,
        key: bool,
        data: Blob,
    },
    /// A sample, `Drain` or `Reset` is dealt with.
    Done,
    /// Nothing more will come, and why.
    Failed(String),
}
wire!(enum Event { Ready { handle, name }, Refused(why), Picture { slot, pts, width, height }, Packet { pts, key, data }, Done, Failed(why) });

/// What a film is for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct What {
    codec: u8,
    width: u32,
    height: u32,
    /// Bits and pictures per second, if it is to be made.
    make: Option<(u32, u32)>,
}
wire!(struct What { codec, width, height, make });

/// From the browser to the process of the film.
#[derive(Debug)]
enum ToFilm {
    /// `soft`: also without a graphics card, for tests.
    Open {
        id: u64,
        what: What,
        soft: bool,
        handle: u64,
    },
    Do(u64, Action),
    Close(u64),
    /// Asks what the machine can do. `true`: not only about encoders.
    Report(bool),
}
wire!(enum ToFilm { Open { id, what, soft, handle }, Do(id, action), Close(id), Report(all) });

#[derive(Debug)]
enum FromFilm {
    Confined(bool),
    Said(u64, Event),
    Report(Vec<String>),
}
wire!(
    enum FromFilm {
        Confined(yes),
        Said(id, event),
        Report(lines),
    }
);

pub fn number(c: Codec) -> Option<u8> {
    match c {
        Codec::H264 => Some(0),
        Codec::Vp9 => Some(1),
        Codec::Av1 => Some(2),
        Codec::H265 => Some(3),
        Codec::Vp8 => Some(4),
        _ => None,
    }
}

fn codec(n: u8) -> Option<Codec> {
    [Codec::H264, Codec::Vp9, Codec::Av1, Codec::H265, Codec::Vp8].get(usize::from(n)).copied()
}

/// Bytes of the brightness and of one colour of a picture.
pub fn parts(width: u32, height: u32) -> (usize, usize) {
    let (w, h) = (width as usize, height as usize);
    (w * h, w.div_ceil(2) * h.div_ceil(2))
}

fn slot_size(width: u32, height: u32) -> usize {
    let (y, c) = parts(width, height);
    (y + 2 * c).next_multiple_of(64)
}

/// Whether there can be a film of this size.
pub fn is_sane(width: u32, height: u32) -> bool {
    let sides = 16..=8192;
    sides.contains(&width) && sides.contains(&height) && width as usize * height as usize <= MAX_PIXELS
}

/// Whether films may get help here, and whether our own decoder may play the
/// part of the graphics card, to try the way there: `FASTSHARK_FILM=1`. With
/// `0` nobody helps.
pub fn mode() -> (bool, bool) {
    let said = std::env::var_os("FASTSHARK_FILM");
    let is = |v: &str| said.as_deref().is_some_and(|s| s == v);
    ((cfg!(windows) || is("1")) && !is("0"), is("1"))
}

// ---- In the browser ----

type Tell = Box<dyn Fn(u64, Event) + Send + Sync>;
type Share = Box<dyn Fn(&os::Memory, &mut dyn FnMut(u64)) + Send + Sync>;

struct Film {
    what: What,
    memory: os::Memory,
    waiting: usize,
    /// Slots with a picture that the site has not copied yet.
    full: [bool; SLOTS],
    /// Somebody works on it.
    is_ready: bool,
}

struct Process {
    number: u32,
    /// Which of [`TRIES`].
    way: u8,
    /// Who does the work, for the page about memory.
    name: String,
    child: os::Child,
    out: Sender<ToFilm>,
}

#[derive(Default)]
struct State {
    /// The one that takes films apart, and the one that makes them.
    processes: [Option<Process>; 2],
    started: u32,
    failures: u32,
    /// What the machine does not know. It may still know smaller ones.
    unknown: Vec<What>,
    /// Why the last one was refused.
    why: String,
    films: HashMap<u64, Film>,
    /// Counts up whenever a film ends, for the one who waits for silence.
    ends: u64,
}

/// Ways to make a film, the best one first: behind which walls (see
/// [`Role::Maker`]), and whether Windows may do it without a card.
#[cfg(windows)]
const TRIES: [(u8, bool); 4] = [(0, false), (1, false), (2, false), (0, true)];
#[cfg(not(windows))]
const TRIES: [(u8, bool); 1] = [(0, false)];

/// The one that worked the last time.
static WAY: AtomicU8 = AtomicU8::new(0);

/// The films of one site.
pub struct Desk {
    state: Mutex<State>,
    /// To the site.
    tell: Tell,
    /// Shares memory with the site and lets the caller say so.
    share: Share,
    soft: bool,
    unconfined: AtomicBool,
}

impl Desk {
    pub fn new(tell: Tell, share: Share, soft: bool) -> Arc<Desk> {
        Arc::new(Desk { state: Mutex::default(), tell, share, soft, unconfined: AtomicBool::new(false) })
    }

    /// Why the last film was refused.
    fn why(&self) -> String {
        lock(&self.state).why.clone()
    }

    /// The processes and who does the work in them.
    pub fn at_work(&self) -> Vec<(u32, String)> {
        let s = lock(&self.state);
        s.processes.iter().flatten().map(|p| (p.child.id(), p.name.clone())).collect()
    }

    fn kill(&self) {
        lock(&self.state).processes.iter_mut().flatten().for_each(|p| p.child.kill());
    }

    /// Something that a site asks for. Without an action, the film is over.
    pub fn act(self: &Arc<Desk>, id: u64, action: Option<Action>) {
        let mut s = lock(&self.state);
        let Some(action) = action else {
            self.close(&mut s, id);
            return;
        };
        let what = match action {
            Action::Open { codec, width, height } => Some(What { codec, width, height, make: None }),
            Action::Make { codec, width, height, bits, pictures } => {
                Some(What { codec, width, height, make: Some((bits.clamp(1000, 200_000_000), pictures.clamp(1, 240))) })
            }
            _ => None,
        };
        if let Some(what) = what {
            if s.films.contains_key(&id) || self.open(&mut s, id, what).is_none() {
                (self.tell)(id, Event::Refused(String::new()));
            }
            return;
        }
        let Some(f) = s.films.get_mut(&id) else { return };
        let is_good = match &action {
            Action::Sample { data, .. } => {
                f.waiting += 1;
                data.0.len() <= MAX_SAMPLE
            }
            Action::Drain | Action::Reset => {
                f.waiting += 1;
                true
            }
            Action::Picture { slot, .. } => {
                f.waiting += 1;
                usize::from(*slot) < SLOTS && f.what.make.is_some()
            }
            // Twice would let the other side write into what is still read.
            Action::Free(i) => f.full.get_mut(usize::from(*i)).is_some_and(std::mem::take),
            Action::Open { .. } | Action::Make { .. } => false,
        };
        if !is_good || f.waiting > MAX_WAITING {
            self.close(&mut s, id);
            (self.tell)(id, Event::Failed(String::new()));
            return;
        }
        let place = usize::from(f.what.make.is_some());
        if let Some(p) = &s.processes[place] {
            let _ = p.out.send(ToFilm::Do(id, action));
        }
    }

    fn open(self: &Arc<Desk>, s: &mut State, id: u64, what: What) -> Option<()> {
        let What { codec, width, height, make } = what;
        self::codec(codec)?;
        let is_unknown = s.unknown.iter().any(|u| {
            u.codec == codec
                && u.make.is_some() == make.is_some()
                && u64::from(u.width) * u64::from(u.height) <= u64::from(width) * u64::from(height)
        });
        if !is_sane(width, height) || s.films.len() >= MAX_FILMS || s.failures >= MAX_FAILURES || is_unknown {
            return None;
        }
        let memory = os::Memory::both(slot_size(width, height) * SLOTS)?;
        s.films.insert(id, Film { what, memory, waiting: 0, full: [false; SLOTS], is_ready: false });
        let done = if make.is_some() {
            let way = s.processes[1].as_ref().map_or(WAY.load(Ordering::Relaxed), |p| p.way);
            (way..TRIES.len() as u8).any(|w| self.hand_over(s, id, w).is_some())
        } else {
            let done = self.hand_over(s, id, 0).is_some();
            s.failures += u32::from(!done);
            done
        };
        if !done {
            s.films.remove(&id);
        }
        done.then_some(())
    }

    /// Gives a film to the process that is for it.
    fn hand_over(self: &Arc<Desk>, s: &mut State, id: u64, way: u8) -> Option<()> {
        let film = s.films.get(&id)?;
        let (what, is_made) = (film.what, film.what.make.is_some());
        let place = &mut s.processes[usize::from(is_made)];
        let (wall, soft) = *TRIES.get(usize::from(way))?;
        if place.as_ref().is_none_or(|p| p.way != way) {
            s.started += 1;
            *place = None;
            *place = self.start(s.started, if is_made { Role::Maker(wall) } else { Role::Film }, way);
        }
        let p = place.as_ref()?;
        let handle = p.child.share(&film.memory)?;
        p.out.send(ToFilm::Open { id, what, soft: self.soft || soft, handle }).ok()
    }

    /// Tries to make a film in the next way.
    fn give_way(self: &Arc<Desk>, s: &mut State, id: u64) -> bool {
        let Some(way) = s.processes[1].as_ref().map(|p| p.way) else { return false };
        // Others that are made there already would end.
        let is_alone = s.films.iter().all(|(i, f)| *i == id || f.what.make.is_none());
        is_alone && (way + 1..TRIES.len() as u8).any(|w| self.hand_over(s, id, w).is_some())
    }

    fn close(self: &Arc<Desk>, s: &mut State, id: u64) {
        let Some(f) = s.films.remove(&id) else { return };
        if let Some(p) = &s.processes[usize::from(f.what.make.is_some())] {
            let _ = p.out.send(ToFilm::Close(id));
        }
        if !s.films.is_empty() {
            return;
        }
        s.ends += 1;
        let (desk, ends) = (Arc::downgrade(self), s.ends);
        let wait = move || {
            std::thread::sleep(REST);
            if let Some(d) = desk.upgrade() {
                let mut s = lock(&d.state);
                if s.ends == ends && s.films.is_empty() {
                    s.processes = [None, None];
                }
            }
        };
        let _ = std::thread::Builder::new().name("film-rest".into()).stack_size(64 << 10).spawn(wait);
    }

    fn start(self: &Arc<Desk>, number: u32, role: Role, way: u8) -> Option<Process> {
        let program = crate::sites::program().ok()?;
        let (child, from, mut to) = os::spawn(&program, role)
            .inspect_err(|e| eprintln!("fastshark: a videók folyamata nem indítható el: {e}"))
            .ok()?;
        let (out, messages) = channel::<ToFilm>();
        let write = move || {
            for m in messages {
                if wire::write(&mut to, &m).is_err() {
                    return;
                }
            }
        };
        let thread = |name: &str| std::thread::Builder::new().name(name.into()).stack_size(256 << 10);
        thread("film-out").spawn(write).ok()?;
        let desk = Arc::downgrade(self);
        let read = move || {
            let mut from = BufReader::with_capacity(4 << 10, from);
            while let Ok(m) = wire::read_up_to::<FromFilm>(&mut from, MAX_SAMPLE as u32 + 1024) {
                let Some(d) = desk.upgrade() else { return };
                match m {
                    FromFilm::Confined(yes) if role == Role::Film => d.unconfined.store(!yes, Ordering::Relaxed),
                    FromFilm::Confined(_) => {}
                    FromFilm::Said(id, e) => d.heard(number, id, e),
                    FromFilm::Report(_) => {}
                }
            }
            if let Some(d) = desk.upgrade() {
                d.gone(number);
            }
        };
        thread("film-in").spawn(read).ok()?;
        Some(Process { number, way, name: String::new(), child, out })
    }

    /// Whether the walls around the process hold.
    pub fn is_confined(&self) -> bool {
        !self.unconfined.load(Ordering::Relaxed)
    }

    fn heard(self: &Arc<Desk>, number: u32, id: u64, e: Event) {
        let mut s = lock(&self.state);
        let s = &mut *s;
        let Some(f) = s.films.get_mut(&id) else { return };
        let (w, h, is_made) = (f.what.width, f.what.height, f.what.make.is_some());
        let Some(p) = s.processes[usize::from(is_made)].as_mut().filter(|p| p.number == number) else { return };
        match e {
            Event::Ready { name, .. } => {
                (self.share)(&f.memory, &mut |handle| (self.tell)(id, Event::Ready { handle, name: String::new() }));
                p.name = name.chars().filter(|c| !c.is_control()).take(80).collect();
                f.is_ready = true;
                if is_made {
                    WAY.store(p.way, Ordering::Relaxed);
                }
            }
            Event::Picture { slot, width, height, .. } => {
                let is_free = f.full.get_mut(usize::from(slot)).is_some_and(|full| !std::mem::replace(full, true));
                if is_free && (1..=w).contains(&width) && (1..=h).contains(&height) {
                    (self.tell)(id, e);
                } else {
                    self.close(s, id);
                    (self.tell)(id, Event::Failed(String::new()));
                }
            }
            Event::Packet { .. } if is_made => (self.tell)(id, e),
            Event::Packet { .. } => {}
            Event::Done => {
                f.waiting = f.waiting.saturating_sub(1);
                (self.tell)(id, e);
            }
            Event::Refused(_) | Event::Failed(_) => {
                if let Event::Failed(why) = &e {
                    s.why = why.chars().take(200).collect();
                } else if let Event::Refused(why) = &e {
                    let new = f.what;
                    s.why = why.chars().take(400).collect();
                    if is_made && self.give_way(s, id) {
                        return;
                    }
                    s.unknown.push(new);
                }
                self.close(s, id);
                (self.tell)(id, e);
            }
        }
    }

    /// The process has ended, and nobody asked it to.
    fn gone(self: &Arc<Desk>, number: u32) {
        let mut s = lock(&self.state);
        let is_it = |p: &Option<Process>| p.as_ref().is_some_and(|p| p.number == number);
        let Some(place) = s.processes.iter().position(is_it) else { return };
        let of_it: Vec<_> =
            s.films.iter().filter(|(_, f)| usize::from(f.what.make.is_some()) == place).map(|(id, _)| *id).collect();
        // Some do not even get so far as to say no.
        if let [id] = of_it[..]
            && place == 1
            && !s.films[&id].is_ready
        {
            s.why = "a folyamat nem indul".into();
            if self.give_way(&mut s, id) {
                return;
            }
        }
        s.processes[place] = None;
        s.failures += 1;
        for id in of_it {
            s.films.remove(&id);
            (self.tell)(id, Event::Failed(String::new()));
        }
    }
}

// ---- In the process of a site ----

/// A film that somebody else takes apart.
pub struct Remote {
    /// To the browser. Nothing means the end.
    send: Box<dyn Fn(Option<Action>) + Send>,
    events: Receiver<Heard>,
    memory: os::Memory,
    size: (u32, u32),
    waiting: usize,
    /// Time, whether it is a key, and bytes: from an encoder.
    packets: Vec<(i64, bool, Vec<u8>)>,
}

/// `Ready` comes with the memory itself.
pub enum Heard {
    Memory(Option<os::Memory>),
    Event(Event),
}

/// Bytes that a film of this size shares.
pub fn shared_size(width: u32, height: u32) -> usize {
    slot_size(width, height) * SLOTS
}

impl Remote {
    pub fn open(
        kind: Codec,
        (width, height): (u32, u32),
        send: Box<dyn Fn(Option<Action>) + Send>,
        events: Receiver<Heard>,
    ) -> Option<Remote> {
        let codec = number(kind).filter(|_| is_sane(width, height))?;
        send(Some(Action::Open { codec, width, height }));
        Remote::wait((width, height), PATIENCE, send, events)
    }

    fn wait(
        size: (u32, u32),
        patience: Duration,
        send: Box<dyn Fn(Option<Action>) + Send>,
        events: Receiver<Heard>,
    ) -> Option<Remote> {
        match events.recv_timeout(patience) {
            Ok(Heard::Memory(Some(memory))) => {
                Some(Remote { send, events, memory, size, waiting: 0, packets: Vec::new() })
            }
            _ => {
                send(None);
                None
            }
        }
    }

    /// Deals with what has come, and waits until no more than `left` things
    /// are under way.
    fn listen(&mut self, left: usize, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken> {
        loop {
            let e = if self.waiting > left {
                self.events.recv_timeout(PATIENCE).map_err(|_| Broken)?
            } else {
                let Ok(e) = self.events.try_recv() else { return Ok(()) };
                e
            };
            match e {
                Heard::Event(Event::Picture { slot, pts, width, height }) => {
                    let p = self.copy(slot, width, height).ok_or(Broken)?;
                    (self.send)(Some(Action::Free(slot)));
                    out.push((pts, p));
                }
                Heard::Event(Event::Packet { pts, key, data }) => self.packets.push((pts, key, data.0)),
                Heard::Event(Event::Done) => self.waiting = self.waiting.saturating_sub(1),
                _ => return Err(Broken),
            }
        }
    }

    fn copy(&self, slot: u8, width: u32, height: u32) -> Option<Picture> {
        let (w, h) = self.size;
        if usize::from(slot) >= SLOTS || width == 0 || height == 0 || width > w || height > h {
            return None;
        }
        let at = usize::from(slot) * slot_size(w, h);
        let (y, c) = parts(width, height);
        let mut planes = [Vec::new(), Vec::new(), Vec::new()];
        for (p, (from, n)) in planes.iter_mut().zip([(0, y), (y, c), (y + c, c)]) {
            self.memory.read_bytes(at + from, p, n);
            if p.len() != n {
                return None;
            }
        }
        let (width, height) = (width as usize, height as usize);
        let half = width.div_ceil(2);
        Some(Picture { width, height, planes, strides: [width, half, half], shared: (1, 1), ..Picture::default() })
    }

    fn ask(&mut self, a: Action) {
        self.waiting += 1;
        (self.send)(Some(a));
    }
}

impl hard::Machine for Remote {
    fn decode(&mut self, pts: i64, data: Vec<u8>, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken> {
        if data.len() > MAX_SAMPLE {
            return Err(Broken);
        }
        self.ask(Action::Sample { pts, data: Blob(data) });
        // One is being decoded, and the next one waits for it.
        self.listen(2, out)
    }

    fn finish(&mut self, out: &mut Vec<(i64, Picture)>) -> Result<(), Broken> {
        self.ask(Action::Drain);
        self.listen(0, out)
    }

    fn reset(&mut self) {
        self.ask(Action::Reset);
        // If that fails, so will the next sample.
        let _ = self.listen(0, &mut Vec::new());
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        (self.send)(None);
    }
}

/// An encoder that somebody else has.
pub struct Maker {
    line: Remote,
    codec: Codec,
    next: usize,
}

impl Maker {
    pub fn open(w: hard::Wish, send: Box<dyn Fn(Option<Action>) + Send>, events: Receiver<Heard>) -> Option<Maker> {
        // Colours are shared by two pixels, and encoders want them whole.
        let (width, height) = (w.size.0 & !1, w.size.1 & !1);
        let codec = number(w.codec).filter(|_| is_sane(width, height))?;
        send(Some(Action::Make { codec, width, height, bits: w.bits, pictures: w.pictures }));
        // Several walls may have to be tried.
        Remote::wait((width, height), PATIENCE * 2, send, events).map(|line| Maker { line, codec: w.codec, next: 0 })
    }

    /// Waits until no more than `left` pictures are under way.
    fn packets(&mut self, left: usize) -> Result<Vec<Packet>, Broken> {
        self.line.listen(left, &mut Vec::new())?;
        let one = |(pts, key, data): (i64, bool, Vec<u8>)| {
            let (data, setup) = if self.codec == Codec::H264 { hard::from_marks(&data) } else { (data, Vec::new()) };
            Packet { pts, key, data, setup }
        };
        Ok(self.line.packets.drain(..).map(one).collect())
    }
}

impl hard::Coder for Maker {
    fn encode(&mut self, pts: i64, p: &Planes, key: bool) -> Result<Vec<Packet>, Broken> {
        let (w, h) = (self.line.size.0 as usize, self.line.size.1 as usize);
        if (p.width & !1, p.height & !1) != (w, h) || p.data.len() < Planes::size(p.width, p.height) {
            return Err(Broken);
        }
        // Then the next slot is free.
        let mut out = self.packets(SLOTS - 1)?;
        let slot = self.next % SLOTS;
        self.next += 1;
        let at = slot * slot_size(w as u32, h as u32);
        let (y, c) = parts(p.width as u32, p.height as u32);
        let (own_y, own_c) = parts(w as u32, h as u32);
        let half = p.width.div_ceil(2);
        for (from, stride, to, w, h) in
            [(0, p.width, 0, w, h), (y, half, own_y, w / 2, h / 2), (y + c, half, own_y + own_c, w / 2, h / 2)]
        {
            for i in 0..h {
                self.line.memory.write_bytes(at + to + i * w, &p.data[from + i * stride..][..w]);
            }
        }
        self.line.ask(Action::Picture { slot: slot as u8, pts, key });
        out.extend(self.packets(SLOTS)?);
        Ok(out)
    }

    fn finish(&mut self) -> Result<Vec<Packet>, Broken> {
        self.line.ask(Action::Drain);
        self.packets(0)
    }
}

// ---- Trying it ----

/// A site and a browser in one, with one film.
struct Trial {
    desk: Arc<Desk>,
    lines: Arc<Mutex<HashMap<u64, Sender<Heard>>>>,
}

impl Trial {
    fn new(soft: bool) -> Trial {
        let lines = Arc::new(Mutex::new(HashMap::<u64, Sender<Heard>>::new()));
        let twins = Arc::new(Mutex::new(None));
        let (all, twin, keep) = (lines.clone(), twins.clone(), twins);
        let tell = move |id, e| {
            let h = if let Event::Ready { .. } = e { Heard::Memory(lock(&twin).take()) } else { Heard::Event(e) };
            if let Some(l) = lock(&all).get(&id) {
                let _ = l.send(h);
            }
        };
        let share = move |m: &os::Memory, say: &mut dyn FnMut(u64)| {
            *lock(&keep) = m.twin();
            say(0);
        };
        Trial { desk: Desk::new(Box::new(tell), Box::new(share), soft), lines }
    }

    fn open(&self, id: u64, kind: Codec, size: (u32, u32)) -> Option<Remote> {
        let (tx, rx) = channel();
        lock(&self.lines).insert(id, tx);
        let desk = self.desk.clone();
        Remote::open(kind, size, Box::new(move |a| desk.act(id, a)), rx)
    }

    fn make(&self, id: u64, codec: Codec, size: (u32, u32)) -> Option<Maker> {
        let (tx, rx) = channel();
        lock(&self.lines).insert(id, tx);
        let desk = self.desk.clone();
        let wish = hard::Wish { codec, size, bits: 4_000_000, pictures: 30 };
        Maker::open(wish, Box::new(move |a| desk.act(id, a)), rx)
    }
}

/// A short film: each picture has a brightness of its own.
pub fn film(size: (u32, u32), count: usize) -> Option<Vec<Vec<u8>>> {
    let mut e = VideoEncoder::new(4e6, 30.0, true).ok()?;
    let one = |i: usize| e.encode(i as i64, &picture(size, i), false).ok();
    Some((0..count).filter_map(one).flatten().map(|p| p.data).collect())
}

fn shade(i: usize) -> u8 {
    40 + (i * 23 % 160) as u8
}

pub fn picture(size: (u32, u32), i: usize) -> Planes {
    let (width, height) = (size.0 as usize, size.1 as usize);
    let mut data = vec![shade(i); Planes::size(width, height)];
    data[width * height..].fill(100);
    Planes { width, height, data }
}

/// Whether these are the pictures of [`picture`], in the right order.
fn are_right(all: &[(i64, Picture)], size: (u32, u32)) -> usize {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let is_right = |(i, (pts, p)): &(usize, &(i64, Picture))| {
        let near = |v: Option<&u8>, o: u8| v.is_some_and(|v| v.abs_diff(o) < 6);
        let middle = p.planes[0].get(h / 2 * p.strides[0] + w / 2);
        *pts == *i as i64 * 1000
            && (p.width, p.height) == (w, h)
            && near(middle, shade(*i))
            && near(p.planes[1].get(99), 100)
            && near(p.planes[2].get(99), 100)
    };
    all.iter().enumerate().filter(is_right).count()
}

/// Whether our own decoder sees in the packets of an encoder what went into it.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn is_well_made(kind: Codec, packets: &[(i64, Vec<u8>)], size: (u32, u32), count: usize) -> Result<(), String> {
    if packets.len() != count {
        return Err(format!("{count} képből {} csomag lett", packets.len()));
    }
    // Only this one can be made and checked with what is here.
    if kind != Codec::H264 {
        return Ok(());
    }
    let mut d = None;
    let mut seen = Vec::new();
    for (pts, data) in packets {
        let (data, setup) = hard::from_marks(data);
        if d.is_none() && !setup.is_empty() {
            let (setup, colors) = (setup.into(), Default::default());
            let t = fastshark_engine::media::Track { id: 0, codec: kind, setup, size, shown: size, colors };
            d = fastshark_engine::media::codec::VideoDecoder::new(&t).ok();
        }
        let (pts, key) = (*pts, seen.is_empty());
        let s = fastshark_engine::media::Sample {
            track: 0,
            dts: pts,
            pts,
            duration: 0,
            key,
            data: data.into(),
            lock: None,
        };
        let p = d.as_mut().ok_or("a kódolt film eleje hiányzik")?.decode(&s);
        seen.extend(p.map_err(|_| "a kódolt film hibás")?.map(|p| (pts, p)));
    }
    let right = are_right(&seen, size);
    if right == count { Ok(()) } else { Err(format!("{count} képből {right} jó")) }
}

/// Makes a film and takes it apart again. The pictures that are right, or
/// where it ended.
fn there_and_back(trial: &Trial, kind: Codec, size: (u32, u32), count: usize) -> Result<usize, String> {
    use hard::{Coder, Machine};
    let at = |step: &'static str| move |_: Broken| step.to_string();
    let mut maker = trial.make(20, kind, size).ok_or_else(|| format!("a kódoló nem nyílik, {}", trial.desk.why()))?;
    let mut all = Vec::new();
    for i in 0..count {
        let new = maker.encode(i as i64 * 1000, &picture(size, i), i == count / 2);
        all.extend(new.map_err(|_| format!("a kódolásnál, a(z) {i}. képnél"))?);
    }
    all.extend(maker.finish().map_err(at("a kódolás végén"))?);
    let (mut out, mut text) = (Vec::new(), None);
    let mut line = trial.open(21, kind, size).ok_or_else(|| format!("a dekóder nem nyílik, {}", trial.desk.why()))?;
    for (i, p) in all.iter().enumerate() {
        if kind == Codec::H264 && !p.setup.is_empty() && text.is_none() {
            text = NalText::new(&p.setup).ok();
        }
        let data = match &mut text {
            Some(t) => t.whole(&p.data).map_err(at("a darabolásnál"))?.to_vec(),
            None => p.data.clone(),
        };
        let r = line.decode(p.pts, data, &mut out);
        r.map_err(|_| format!("a lejátszásnál, a(z) {i}. mintánál a {}-ből", all.len()))?;
    }
    line.finish(&mut out).map_err(at("a lejátszás végén"))?;
    let right = are_right(&out, size);
    if right != count {
        let some: Vec<_> =
            out.iter().take(3).map(|(t, p)| (*t, p.width, p.height, p.planes[0].first().copied())).collect();
        println!("[--]   {} minta, {} kép, jó: {right}, az első: {some:?}", all.len(), out.len());
    }
    Ok(right)
}

/// Tries the way to the process for films and back. `check` hears what should
/// be so, and the answer is what the machine of the user can do.
pub fn try_out(check: &mut impl FnMut(&str, bool)) -> String {
    use hard::Machine;
    let size = (640, 360);
    let samples = film(size, 24).unwrap_or_default();
    let trial = Trial::new(true);
    let mut right = 0;
    let mut out = Vec::new();
    if let Some(mut r) = trial.open(1, Codec::Vp9, size) {
        for (i, s) in samples.iter().enumerate() {
            if r.decode(i as i64 * 1000, s.clone(), &mut out).is_err() {
                break;
            }
        }
        let _ = r.finish(&mut out);
        right = are_right(&out, size);
        // Whatever a site sends, only its own film may stop.
        let mut nonsense = trial.open(2, Codec::Vp9, size);
        for i in 0..20u8 {
            let bytes: Vec<u8> = (0..999u32).map(|k| ((k * 7919) >> (i % 9)) as u8 ^ i).collect();
            if nonsense.as_mut().is_some_and(|n| n.decode(0, bytes, &mut Vec::new()).is_err()) {
                nonsense = None;
            }
        }
        r.reset();
        let again = samples.first().is_some_and(|s| r.decode(7, s.clone(), &mut out).is_ok());
        let again = again && r.finish(&mut out).is_ok() && out.last().is_some_and(|p| p.0 == 7);
        check("egy hibás videó mellett a másik megy tovább", again);
        trial.desk.kill();
        let _ = r.decode(8, Vec::new(), &mut out);
        let ends = r.decode(8, Vec::new(), &mut out).is_err() || r.finish(&mut out).is_err();
        check("a videófolyamat összeomlását a lejátszó észreveszi", ends);
    }
    check("a videók külön folyamatban is jók", right == samples.len() && right > 20);
    let trial = Trial::new(true);
    for (kind, name) in [(Codec::Vp9, "VP9"), (Codec::H264, "H.264")] {
        let start = std::time::Instant::now();
        match there_and_back(&trial, kind, size, 24) {
            Ok(n) => check(&format!("oda-vissza kódolva is jók ({name})"), n == 24),
            Err(why) => {
                let (took, way) = (start.elapsed().as_millis(), WAY.load(Ordering::Relaxed));
                println!(
                    "[--]   {name}: ezen a rendszeren nem próbálható ({why}: {}), {took} ms, {way}. módon",
                    trial.desk.why()
                );
                // The same without the walls tells whether they are to blame.
                let free = coding(kind, size, (4_000_000, 30), true).map(|c| c.name());
                println!("[--]   {name}, elzárás nélkül: kódol: {free:?}");
            }
        }
    }
    for (kind, name) in
        [(Codec::H264, "H.264"), (Codec::H265, "H.265"), (Codec::Av1, "AV1"), (Codec::Vp9, "VP9"), (Codec::Vp8, "VP8")]
    {
        let inside = trial.open(40, kind, size).map(|_| trial.desk.at_work().swap_remove(0).1);
        let free = backend(kind, size, true).map(|b| b.name());
        println!("[--]   {name} dekódere: {:?} ({}), elzárás nélkül: {free:?}", inside, trial.desk.why());
    }
    if os::CONFINES {
        check("és az is el van zárva", trial.desk.is_confined());
    }
    what_it_can()
}

/// What the graphics card of the machine does, one line for each.
pub fn what_it_can() -> String {
    use hard::Machine;
    const KNOWN: [(Codec, &str); 5] =
        [(Codec::H264, "H.264"), (Codec::H265, "H.265"), (Codec::Av1, "AV1"), (Codec::Vp9, "VP9"), (Codec::Vp8, "VP8")];
    if !mode().0 {
        return "hardveres videó: ezen a rendszeren nincs".into();
    }
    let size = (1920, 1080);
    let trial = Trial::new(false);
    let mut said = Vec::new();
    let mut name = None;
    for ((kind, codec), id) in KNOWN.into_iter().zip(1..) {
        let line = trial.open(id, kind, size);
        name = trial.desk.at_work().into_iter().map(|w| w.1).find(|n| !n.is_empty()).or(name);
        said.push(match line {
            None => format!("{codec} lejátszása: nem ({})", trial.desk.why()),
            Some(mut r) => {
                let speed = |r: &mut Remote, size| {
                    let samples = film(size, 20)?;
                    let (mut start, mut out, mut count) = (std::time::Instant::now(), Vec::new(), 0);
                    for round in 0..6 {
                        // The first time only makes everything ready.
                        if round == 1 {
                            (count, start) = (0, std::time::Instant::now());
                        }
                        for s in &samples {
                            r.decode(0, s.clone(), &mut out).ok()?;
                            count += out.drain(..).count();
                        }
                    }
                    r.finish(&mut out).ok()?;
                    Some(start.elapsed().as_secs_f64() * 1000.0 / (count + out.len()).max(1) as f64)
                };
                if kind == Codec::Vp9 {
                    let usual = speed(&mut r, size);
                    drop(r);
                    let large = (3840, 2160);
                    let large = trial.open(id + 50, kind, large).and_then(|mut r| speed(&mut r, large));
                    let text = |v: Option<f64>| v.map_or("hibázik".into(), |v| format!("{v:.1} ms képenként"));
                    format!("{codec} lejátszása: igen (1080p: {}, 4K: {})", text(usual), text(large))
                } else {
                    format!("{codec} lejátszása: igen")
                }
            }
        });
    }
    for ((kind, codec), id) in [KNOWN[0], KNOWN[2]].into_iter().zip(10..) {
        let line = trial.make(id, kind, size);
        said.push(if line.is_some() {
            let by = trial.desk.at_work().pop().map(|w| w.1).unwrap_or_default();
            let how = ["", " (enyhébb elzárással)", " (gyenge elzárással)", " (szoftveresen)"];
            format!("{codec} felvétele: igen, {by}{}", how[usize::from(WAY.load(Ordering::Relaxed)).min(3)])
        } else {
            format!("{codec} felvétele: nem ({})", trial.desk.why())
        });
    }
    let wall = if trial.desk.is_confined() { "" } else { "a videófolyamat nincs elzárva" };
    said.insert(
        0,
        format!("videóegység (a processzorban vagy a videókártyán): {} {wall}", name.unwrap_or("nem érhető el".into())),
    );
    said.join("\n")
}

/// Everything about the machine, for whoever looks for a mistake: first behind
/// the usual walls, then without some of them. Only our own clips are played
/// there.
pub fn report() -> String {
    let trials = [
        ("elzárva, ahogy a videók futnak", Role::Film),
        #[cfg(windows)]
        ("a felvétel enyhébb elzárása", Role::Maker(1)),
        #[cfg(windows)]
        ("a felvétel gyengébb elzárása", Role::Maker(2)),
        #[cfg(windows)]
        ("elzárás nélkül, csak összehasonlításul", Role::Maker(3)),
    ];
    let ask = |role: Role| -> Option<Vec<String>> {
        let (mut child, from, mut to) = os::spawn(&crate::sites::program().ok()?, role).ok()?;
        wire::write(&mut to, &ToFilm::Report(role == Role::Film)).ok()?;
        let (tell, answer) = channel();
        let read = move || {
            let mut from = BufReader::new(from);
            while let Ok(m) = wire::read_up_to::<FromFilm>(&mut from, 1 << 20) {
                if let FromFilm::Report(lines) = m {
                    let _ = tell.send(lines);
                    return;
                }
            }
        };
        std::thread::Builder::new().name("film-report".into()).spawn(read).ok()?;
        let lines = answer.recv_timeout(Duration::from_secs(60)).ok();
        child.kill();
        lines
    };
    let mut out = vec![format!("Fastshark {}", env!("CARGO_PKG_VERSION"))];
    for (name, role) in trials {
        out.push(format!("\n== {name}"));
        out.extend(ask(role).unwrap_or(vec!["nincs válasz".into()]));
    }
    out.push("\n== rajzolás a videokártyával (WebGL)".into());
    out.extend(crate::gpu::report());
    out.join("\n")
}

// ---- In the process of the films ----

/// A picture where the decoder has it.
pub enum Raw<'r> {
    /// Brightness and colours in planes, and the bytes from row to row.
    Planes([&'r [u8]; 3], [usize; 3]),
    /// Both colours by turns in one plane. `wide`: two bytes for each number.
    #[cfg_attr(not(windows), allow(dead_code))]
    Pairs { bright: &'r [u8], colors: &'r [u8], stride: usize, wide: bool },
}

/// Where a backend leaves its pictures: with the time, width and height.
/// `false` if nobody wants any more.
pub type Show<'s> = dyn FnMut(i64, u32, u32, Raw) -> bool + 's;

/// What decodes in there.
pub trait Backend {
    fn name(&self) -> String;
    /// Pictures may be kept back as long as there is more to do.
    fn push(&mut self, pts: i64, data: &[u8], show: &mut Show) -> Result<(), String>;
    /// Hands over what is ready.
    fn settle(&mut self, _: &mut Show) -> Result<(), String> {
        Ok(())
    }
    fn drain(&mut self, show: &mut Show) -> Result<(), String>;
    fn reset(&mut self) -> Result<(), String>;
}

/// Where an encoder leaves its packets: with the time, and whether it is a key.
pub type Give<'s> = dyn FnMut(i64, bool, Vec<u8>) + 's;

/// The same for encoders. Pictures are planes without anything between them.
pub trait Coding {
    fn name(&self) -> String;
    fn push(&mut self, pts: i64, key: bool, planes: &[u8], give: &mut Give) -> Result<(), String>;
    fn drain(&mut self, give: &mut Give) -> Result<(), String>;
}

/// Our own encoder, to try the way.
struct OwnCoding(VideoEncoder, (usize, usize));

impl Coding for OwnCoding {
    fn name(&self) -> String {
        "saját".into()
    }

    fn push(&mut self, pts: i64, key: bool, planes: &[u8], give: &mut Give) -> Result<(), String> {
        let (width, height) = self.1;
        let all = self.0.encode(pts, &Planes { width, height, data: planes.to_vec() }, key).map_err(|_| "hiba")?;
        all.into_iter().for_each(|p| give(p.pts, p.key, p.data));
        Ok(())
    }

    fn drain(&mut self, _: &mut Give) -> Result<(), String> {
        Ok(())
    }
}

fn coding(kind: Codec, size: (u32, u32), (bits, pictures): (u32, u32), soft: bool) -> Result<Box<dyn Coding>, String> {
    let own = || {
        let e = VideoEncoder::new(bits.into(), pictures.into(), true).ok().filter(|_| soft && kind == Codec::Vp9)?;
        Some(Box::new(OwnCoding(e, (size.0 as usize, size.1 as usize))) as Box<dyn Coding>)
    };
    os::film_encoder(kind, size, (bits, pictures), soft).or_else(|why| own().ok_or(why))
}

/// Our own decoder, so that the way there and back can be tried everywhere.
struct Own(fastshark_engine::media::codec::VideoDecoder);

impl Own {
    fn open(kind: Codec, size: (u32, u32)) -> Option<Box<dyn Backend>> {
        let (setup, colors) = Default::default();
        let t = fastshark_engine::media::Track { id: 0, codec: kind, setup, size, shown: size, colors };
        let d = fastshark_engine::media::codec::VideoDecoder::new(&t).ok()?;
        Some(Box::new(Own(d)))
    }
}

impl Backend for Own {
    fn name(&self) -> String {
        "saját".into()
    }

    fn push(&mut self, pts: i64, data: &[u8], show: &mut Show) -> Result<(), String> {
        let s = fastshark_engine::media::Sample {
            track: 0,
            dts: pts,
            pts,
            duration: 0,
            key: false,
            data: data.to_vec().into(),
            lock: None,
        };
        if let Some(p) = self.0.decode(&s).map_err(|_| "hiba")? {
            let planes = p.planes.each_ref().map(|p| &p[..]);
            show(pts, p.width as u32, p.height as u32, Raw::Planes(planes, p.strides));
        }
        Ok(())
    }

    fn drain(&mut self, _: &mut Show) -> Result<(), String> {
        Ok(())
    }

    fn reset(&mut self) -> Result<(), String> {
        self.0.reset();
        Ok(())
    }
}

fn backend(kind: Codec, size: (u32, u32), soft: bool) -> Result<Box<dyn Backend>, String> {
    let own = |why| Own::open(kind, size).filter(|_| soft && !matches!(kind, Codec::H264 | Codec::H265)).ok_or(why);
    os::film_decoder(kind, size, soft).or_else(own)
}

/// Writes a picture down in the form that sites expect. `None` if it is not
/// whole.
pub fn write_down(m: &mut os::Memory, at: usize, width: u32, height: u32, raw: &Raw) -> Option<()> {
    let (w, h) = (width as usize, height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (y, c) = parts(width, height);
    let row = |p: &'_ [u8], stride: usize, i: usize, n: usize| -> Option<std::ops::Range<usize>> {
        let from = i.checked_mul(stride)?;
        (from + n <= p.len()).then_some(from..from + n)
    };
    match raw {
        Raw::Planes(planes, strides) => {
            for ((p, s), (to, w, h)) in planes.iter().zip(strides).zip([(0, w, h), (y, cw, ch), (y + c, cw, ch)]) {
                for i in 0..h {
                    m.write_bytes(at + to + i * w, &p[row(p, *s, i, w)?]);
                }
            }
        }
        Raw::Pairs { bright, colors, stride, wide: false } => {
            for i in 0..h {
                m.write_bytes(at + i * w, &bright[row(bright, *stride, i, w)?]);
            }
            let (mut us, mut vs) = (vec![0; cw], vec![0; cw]);
            for i in 0..ch {
                let both = colors[row(colors, *stride, i, cw * 2)?].as_chunks::<2>().0;
                for ((u, v), b) in us.iter_mut().zip(&mut vs).zip(both) {
                    (*u, *v) = (b[0], b[1]);
                }
                m.write_bytes(at + y + i * cw, &us);
                m.write_bytes(at + y + c + i * cw, &vs);
            }
        }
        Raw::Pairs { bright, colors, stride, wide: true } => {
            // Ten bits in the upper part of sixteen; the screen has eight.
            let short = |b: [u8; 2]| ((u32::from(u16::from_le_bytes(b)) + 128) >> 8).min(255) as u8;
            let mut line = vec![0; w];
            for i in 0..h {
                let from = bright[row(bright, *stride, i, w * 2)?].as_chunks::<2>().0;
                line.iter_mut().zip(from).for_each(|(o, b)| *o = short(*b));
                m.write_bytes(at + i * w, &line);
            }
            let (mut us, mut vs) = (vec![0; cw], vec![0; cw]);
            for i in 0..ch {
                let both = colors[row(colors, *stride, i, cw * 4)?].as_chunks::<4>().0;
                for ((u, v), b) in us.iter_mut().zip(&mut vs).zip(both) {
                    (*u, *v) = (short([b[0], b[1]]), short([b[2], b[3]]));
                }
                m.write_bytes(at + y + i * cw, &us);
                m.write_bytes(at + y + c + i * cw, &vs);
            }
        }
    }
    Some(())
}

/// One film: a thread of its own.
struct Work {
    id: u64,
    size: (u32, u32),
    memory: os::Memory,
    jobs: Receiver<Action>,
    /// Those that came while a slot was needed.
    late: VecDeque<Action>,
    free: Vec<u8>,
    out: Arc<Mutex<os::Writer>>,
}

impl Work {
    fn say(&self, e: Event) {
        if wire::write(&mut *lock(&self.out), &FromFilm::Said(self.id, e)).is_err() {
            std::process::exit(0);
        }
    }

    /// Hands a picture over. `false` if nobody wants it any more.
    fn show(&mut self, pts: i64, width: u32, height: u32, raw: &Raw) -> bool {
        if width == 0 || height == 0 || width > self.size.0 || height > self.size.1 {
            return false;
        }
        let slot = loop {
            if let Some(s) = self.free.pop() {
                break s;
            }
            match self.jobs.recv() {
                Ok(Action::Free(s)) => self.free.push(s),
                Ok(a) => self.late.push_back(a),
                Err(_) => return false,
            }
        };
        let at = usize::from(slot) * slot_size(self.size.0, self.size.1);
        if write_down(&mut self.memory, at, width, height, raw).is_none() {
            return false;
        }
        self.say(Event::Picture { slot, pts, width, height });
        true
    }

    fn make(mut self, kind: Codec, how: (u32, u32), soft: bool) {
        let mut b = match coding(kind, self.size, how, soft) {
            Ok(b) => b,
            Err(why) => return self.say(Event::Refused(why)),
        };
        self.say(Event::Ready { handle: 0, name: b.name() });
        let (y, c) = parts(self.size.0, self.size.1);
        let mut planes = Vec::new();
        while let Ok(a) = self.jobs.recv() {
            let mut give = |pts, key, data| self.say(Event::Packet { pts, key, data: Blob(data) });
            let r = match a {
                Action::Picture { slot, pts, key } if usize::from(slot) < SLOTS => {
                    let at = usize::from(slot) * slot_size(self.size.0, self.size.1);
                    self.memory.read_bytes(at, &mut planes, y + 2 * c);
                    b.push(pts, key, &planes, &mut give)
                }
                Action::Drain => b.drain(&mut give),
                _ => Err("érthetetlen kérés".into()),
            };
            if let Err(why) = r {
                return self.say(Event::Failed(why));
            }
            self.say(Event::Done);
        }
        self.late.clear();
    }

    fn run(mut self, kind: Codec, soft: bool) {
        let mut b = match backend(kind, self.size, soft) {
            Ok(b) => b,
            Err(why) => return self.say(Event::Refused(why)),
        };
        self.say(Event::Ready { handle: 0, name: b.name() });
        loop {
            let next = self.late.pop_front().or_else(|| self.jobs.try_recv().ok());
            let mut ok = true;
            let mut show = |pts, w, h, raw: Raw| {
                ok = ok && self.show(pts, w, h, &raw);
                ok
            };
            // While there is nothing to do, nothing is kept back.
            let Some(a) = next else {
                if let Err(why) = b.settle(&mut show) {
                    return self.say(Event::Failed(why));
                }
                let Ok(a) = self.jobs.recv() else { return };
                self.late.push_back(a);
                continue;
            };
            let r = match a {
                Action::Sample { pts, data } => b.push(pts, &data.0, &mut show),
                Action::Drain => b.drain(&mut show),
                Action::Reset => b.reset(),
                Action::Free(s) => {
                    self.free.push(s);
                    continue;
                }
                Action::Open { .. } | Action::Make { .. } | Action::Picture { .. } => Err("érthetetlen kérés".into()),
            };
            if let Err(why) = r {
                return self.say(Event::Failed(why));
            }
            if !ok {
                return self.say(Event::Failed("a kép nem adható át".into()));
            }
            self.say(Event::Done);
        }
    }
}

pub fn main() -> ExitCode {
    let Ok((from, to)) = os::pipes() else { return ExitCode::FAILURE };
    let out = Arc::new(Mutex::new(to));
    if wire::write(&mut *lock(&out), &FromFilm::Confined(os::confine())).is_err() {
        return ExitCode::FAILURE;
    }
    let mut from = BufReader::with_capacity(64 << 10, from);
    let mut films: HashMap<u64, Sender<Action>> = HashMap::new();
    while let Ok(m) = wire::read::<ToFilm>(&mut from) {
        match m {
            ToFilm::Open { id, what, soft, handle } => {
                let What { codec, width, height, make } = what;
                let memory = os::Memory::open(handle, slot_size(width, height) * SLOTS);
                let (Some(kind), Some(memory)) = (self::codec(codec), memory) else { return ExitCode::FAILURE };
                let (tx, jobs) = channel();
                let free = (0..SLOTS as u8).collect();
                let late = VecDeque::new();
                let line = out.clone();
                let w = Work { id, size: (width, height), memory, jobs, late, free, out: out.clone() };
                let thread = std::thread::Builder::new().name("film".into()).stack_size(4 << 20);
                if thread
                    .spawn(move || {
                        let run = std::panic::AssertUnwindSafe(|| match make {
                            Some(how) => w.make(kind, how, soft),
                            None => w.run(kind, soft),
                        });
                        if std::panic::catch_unwind(run).is_err() {
                            let _ = wire::write(
                                &mut *lock(&line),
                                &FromFilm::Said(id, Event::Failed("összeomlott".into())),
                            );
                        }
                    })
                    .is_err()
                {
                    return ExitCode::FAILURE;
                }
                films.insert(id, tx);
            }
            ToFilm::Do(id, a) => {
                if let Some(f) = films.get(&id) {
                    let _ = f.send(a);
                }
            }
            ToFilm::Close(id) => drop(films.remove(&id)),
            ToFilm::Report(all) => {
                let _ = wire::write(&mut *lock(&out), &FromFilm::Report(os::film_report(all)));
            }
        }
    }
    // The browser is gone, or wants this to end.
    ExitCode::SUCCESS
}
