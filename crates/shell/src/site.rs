//! The process of one site. It holds everything the tabs of the site share,
//! runs their scripts and draws the visible one. It has no window, network or
//! files of its own; see `proto` for how it asks for things.

use crate::film;
use crate::frames::SMALL;
use crate::freeze;
use crate::glide::{self, Glide, Turn};
use crate::gpu;
use crate::os;
use crate::proto::{
    self, Answer, Call, Cursor, FileJob, Framed, Frozen, Given, Held, Hello, Hold, Hole, Kind, Look, Mail, NOT_HERE,
    Open, Path, Report, Served, SocketAction, SocketEvent, Step, TabEvent, TabInput, ToBrowser, ToSite, Under,
};
use crate::shared::Paper;
use crate::sound::Ring;
use crate::wire::{self, Blob};
use fastshark_engine::capture::{self, Why};
use fastshark_engine::css::color::Color;
use fastshark_engine::depot::{Depot, FileAnswer, FileCall};
use fastshark_engine::dom::{Document, NodeId};
use fastshark_engine::flat::outward;
use fastshark_engine::frame::{Shot, Shown, Surface};
use fastshark_engine::gauge;
use fastshark_engine::gl;
use fastshark_engine::layout::changes::{difference, place_of, scrolled};
use fastshark_engine::layout::{Area, Scrolls, image_source, left_of};
use fastshark_engine::media::file::Piece;
use fastshark_engine::media::sound::{Device, Frame, Mixer, Speaker};
use fastshark_engine::media::{Codec, draw, hard, player};
use fastshark_engine::net::{self, Fetch, Fetched, Flow, Request, Response, STOPPED};
use fastshark_engine::page::Foreseen;
use fastshark_engine::paint::{self, Canvas, Ground, Mark, Painter, Parts, Rect};
use fastshark_engine::rtc::ways;
use fastshark_engine::script::frames::{self as inner, NEWEST, Wish};
use fastshark_engine::script::storage::{Mirror, Storage, StoreAnswer, StoreCall};
use fastshark_engine::script::worker::{self, Parcel};
use fastshark_engine::script::{self, Input, Mouse, MouseKind, Output, Script, Setup};
use fastshark_engine::select::{Place, Spot, Text};
use fastshark_engine::session::{Effect, Key, Modifiers, Session};
use fastshark_engine::socket::{self, Action, Connect, Line, Listener};
use fastshark_engine::speech;
use fastshark_engine::state::{self, Control};
use fastshark_engine::text::FontContext;
use fastshark_engine::waiting;
use fastshark_engine::{Engine, Error, Navigation, Page, STACK_SIZE, State, Url, View, Viewport, page, services};
use std::collections::{HashMap, VecDeque};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A box, where it came from, and when it shall come to rest.
type Resting = (NodeId, Option<(f32, f32)>, Instant);

const SELECTION: Color = Color(0x552F_8FD8);
const MATCH: Color = Color(0x88FF_8C1A);
const OTHER_MATCH: Color = Color(0x66FF_E01A);

/// Decoded pixels kept for the tabs of the site: at first, and at most. In
/// between they fill the page that is shown a few times.
const IMAGE_BUDGET: [usize; 2] = [24 << 20, 64 << 20];
/// So long after the last step of the wheel the user has finished.
const REST_AFTER: Duration = Duration::from_millis(200);
/// Background tabs give their layout back after this long.
const HIBERNATE_AFTER: Duration = Duration::from_secs(30);

/// What scripts were told about their cookies, by the address of the page.
#[derive(Default)]
struct Cookies {
    /// Goes up with every change.
    version: u64,
    known: HashMap<Url, (Instant, String)>,
}

/// Cookies also expire without a word.
const COOKIES_FRESH: Duration = Duration::from_secs(1);

/// The line to the browser.
struct Client {
    out: Mutex<os::Writer>,
    waiting: Mutex<HashMap<u64, SyncSender<Answer>>>,
    /// Those that get their answer in parts.
    flows: Mutex<HashMap<u64, Sender<Answer>>>,
    next: AtomicU64,
    sockets: Mutex<HashMap<u64, Listener>>,
    /// Pages that let something be read aloud.
    speakers: Mutex<HashMap<u64, speech::Tell>>,
    ways: Mutex<HashMap<u64, ways::Tell>>,
    grabs: Mutex<HashMap<u64, capture::Tell>>,
    /// Films that the graphics card helps with, and how much memory each has.
    films: Mutex<HashMap<u64, (Sender<film::Heard>, usize)>>,
    /// Pages that draw with it.
    drawers: Mutex<HashMap<u64, Sender<gpu::Heard>>>,
    cookies: Mutex<Cookies>,
    /// What pages have stored, for good and by tab.
    stored: Mutex<HashMap<Option<u64>, Arc<Mirror>>>,
    speaker: Speakers,
}

impl Client {
    fn send(&self, m: &ToBrowser) {
        let mut out = self.out.lock().unwrap_or_else(PoisonError::into_inner);
        if wire::write(&mut *out, m).is_err() {
            // Without the browser there is nobody to work for.
            std::process::exit(0);
        }
    }

    fn event(&self, tab: u64, doc: u64, event: TabEvent) {
        self.send(&ToBrowser::Event { tab, doc, event });
    }

    fn cookies(&self) -> std::sync::MutexGuard<'_, Cookies> {
        self.cookies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cookies_changed(&self) {
        let mut c = self.cookies();
        c.version += 1;
        c.known.clear();
    }

    /// Asks and waits for the answer. Any thread may do it at any time.
    fn call(&self, call: Call) -> Answer {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner).insert(id, tx);
        self.send(&ToBrowser::Call { id, call });
        rx.recv().unwrap_or(Answer::Refused)
    }

    fn heard(&self, id: u64, e: SocketEvent) {
        let e = match e {
            SocketEvent::Open(protocol) => socket::Event::Open { protocol },
            SocketEvent::News(n) => socket::Event::News(n),
            SocketEvent::Text(t) => socket::Event::Text(t),
            SocketEvent::Data(d) => socket::Event::Data(d.0),
            SocketEvent::Sent(n) => socket::Event::Sent(n),
            SocketEvent::Closed { code, reason, clean } => socket::Event::Closed { code, reason, clean },
        };
        if let Some(l) = self.sockets.lock().unwrap_or_else(PoisonError::into_inner).get(&id) {
            (l.tell)(e);
        }
    }

    fn grabbed(&self, id: u64, e: Held) {
        let tell = self.grabs.lock().unwrap_or_else(PoisonError::into_inner).get(&id).cloned();
        let Some(tell) = tell else { return };
        tell(match e {
            Held::Allowed(sound, picture) => capture::Event::Allowed { sound, picture },
            Held::Refused(w) => capture::Event::Refused(match w {
                0 => Why::Denied,
                1 => Why::Missing,
                3 => Why::Known,
                4 => Why::Unable,
                _ => Why::Busy,
            }),
            Held::Sound(b) => capture::Event::Sound(crate::capture::unpacked(&b.0)),
            Held::Picture(w, h, b) => capture::Event::Picture(w, h, b.0),
            Held::Ended(picture) => capture::Event::Ended(picture),
            Held::Place(p) => capture::Event::Place(p),
            Held::Key(p) => capture::Event::Key(p),
            Held::Clip(c) => capture::Event::Clip(c),
            Held::Clicked => capture::Event::Clicked,
            Held::Words(l, last) => capture::Event::Words(l, last),
            Held::Voice(on) => capture::Event::Voice(on),
            Held::Nothing => capture::Event::Nothing,
        });
    }

    fn moved(&self, id: u64, news: Path) {
        let tell = self.ways.lock().unwrap_or_else(PoisonError::into_inner).get(&id).cloned();
        if let Some(tell) = tell {
            tell(match news {
                Path::Open(l) => ways::News::Open(l),
                Path::Came(way, from, data) => ways::News::Came(way, from, data.0),
                Path::Found(n, l) => ways::News::Found(n, l),
                Path::Lost(way) => ways::News::Lost(way),
            });
        }
    }

    fn filmed(&self, id: u64, e: film::Event) {
        let all = self.films.lock().unwrap_or_else(PoisonError::into_inner);
        // On some systems it has to be taken, whoever wants it.
        let memory =
            |size| if let film::Event::Ready { handle, .. } = e { os::Memory::open(handle, size) } else { None };
        let Some((f, size)) = all.get(&id) else { return drop(memory(0)) };
        let is_memory = matches!(e, film::Event::Ready { .. });
        let _ = f.send(if is_memory { film::Heard::Memory(memory(*size)) } else { film::Heard::Event(e) });
    }

    /// A line to somebody who helps with a film of this size.
    #[allow(clippy::type_complexity)]
    fn film_line(
        self: &Arc<Self>,
        size: (u32, u32),
    ) -> (Box<dyn Fn(Option<film::Action>) + Send>, Receiver<film::Heard>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.films.lock().unwrap_or_else(PoisonError::into_inner).insert(id, (tx, film::shared_size(size.0, size.1)));
        let client = self.clone();
        let send = move |action: Option<film::Action>| {
            if action.is_none() {
                client.films.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
            }
            client.send(&ToBrowser::Film { id, action });
        };
        (Box::new(send), rx)
    }

    fn drawn(&self, id: u64, e: gpu::Event) {
        // On some systems it has to be taken, whoever wants it.
        let h = match e {
            gpu::Event::Room { handle, size } => gpu::Heard::Room(gpu::room(handle, size), size),
            e => gpu::Heard::Event(e),
        };
        if let Some(d) = self.drawers.lock().unwrap_or_else(PoisonError::into_inner).get(&id) {
            let _ = d.send(h);
        }
    }

    /// A context for WebGL, for `gl::HOST`.
    fn draw(self: &Arc<Self>, second: bool, given: gl::Given, size: (u32, u32), tell: gl::Tell) -> Option<gl::Send> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        let line = self.clone();
        let free = move |s| line.send(&ToBrowser::Gl { id, action: Some(gpu::Action::Free(s)) });
        let work = move || gpu::listen(&rx, &tell, &free);
        std::thread::Builder::new().name("gl".into()).stack_size(256 << 10).spawn(work).ok()?;
        self.drawers.lock().unwrap_or_else(PoisonError::into_inner).insert(id, tx);
        let send = move |c: &Client, action| c.send(&ToBrowser::Gl { id, action });
        send(self, Some(gpu::Action::Open { second, given, width: size.0, height: size.1 }));
        /// Tells the browser when nobody wants it any more.
        struct Open(Arc<Client>, u64);
        impl Drop for Open {
            fn drop(&mut self) {
                self.0.drawers.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.1);
                self.0.send(&ToBrowser::Gl { id: self.1, action: None });
            }
        }
        let open = Open(self.clone(), id);
        Some(Box::new(move |w| {
            send(&open.0, Some(gpu::action(w)));
            true
        }))
    }

    fn film(self: &Arc<Self>, kind: Codec, size: (u32, u32)) -> Option<Box<dyn hard::Machine>> {
        let (send, events) = film::is_sane(size.0, size.1).then(|| self.film_line(size))?;
        Some(Box::new(film::Remote::open(kind, size, send, events)?))
    }

    fn film_maker(self: &Arc<Self>, w: hard::Wish) -> Option<Box<dyn hard::Coder>> {
        let size = (w.size.0 & !1, w.size.1 & !1);
        let (send, events) = film::is_sane(size.0, size.1).then(|| self.film_line(size))?;
        Some(Box::new(film::Maker::open(w, send, events)?))
    }

    fn spoken(&self, id: u64, e: speech::Event) {
        if let Some(tell) = self.speakers.lock().unwrap_or_else(PoisonError::into_inner).get(&id) {
            tell(e);
        }
    }

    fn answered(&self, id: u64, answer: Answer) {
        let flow = self.flows.lock().unwrap_or_else(PoisonError::into_inner).get(&id).cloned();
        if let Some(f) = flow {
            let _ = f.send(answer);
            return;
        }
        let waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
        if let Some(w) = waiting {
            let _ = w.send(answer);
        }
    }

    fn file(&self, origin: &str, c: FileCall) -> FileAnswer {
        let job = match c {
            FileCall::Names => FileJob::Names,
            FileCall::Length(n) => FileJob::Length(n),
            FileCall::Read { name, from, length } => FileJob::Read { name, from, length },
            FileCall::Append(n, b) => FileJob::Append(n, Blob(b)),
            FileCall::Replace(n, b) => FileJob::Replace(n, Blob(b)),
            FileCall::Remove(n) => FileJob::Remove(n),
        };
        match self.call(Call::File { origin: origin.into(), job }) {
            Answer::Names(n) => FileAnswer::Names(n),
            Answer::Bytes(b) => FileAnswer::Bytes(b.0),
            Answer::Number(n) => FileAnswer::Number(n),
            _ => FileAnswer::Failed,
        }
    }

    fn store(&self, tab: Option<u64>, call: StoreCall) -> StoreAnswer {
        let mirror = self.stored().entry(tab).or_default().clone();
        let ask = |call| match self.call(Call::Store { tab, call }) {
            Answer::Stored(a) => a,
            _ => StoreAnswer::Done(false),
        };
        let tell = |call| {
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            self.send(&ToBrowser::Call { id, call: Call::Store { tab, call } });
        };
        mirror.answer(call, ask, tell)
    }

    fn stored(&self) -> std::sync::MutexGuard<'_, HashMap<Option<u64>, Arc<Mirror>>> {
        self.stored.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the engine asks the browser for.
struct Outside(Arc<Client>);

/// The answer to the last wish for a loudspeaker.
type Speakers = (Mutex<HashMap<String, Wished>>, Condvar);

/// The last wish for one loudspeaker, and the answer.
#[derive(Default)]
struct Wished {
    number: u64,
    answer: Option<Option<Ring>>,
}

/// A loudspeaker that is closed when nobody needs it any more.
struct Loud(Ring, Arc<Client>, String, u64);

impl Device for Loud {
    fn rate(&self) -> u32 {
        self.0.rate()
    }
    fn heard(&self) -> u64 {
        self.0.heard()
    }
    fn taken(&self) -> u64 {
        self.0.taken()
    }
    fn chunk(&self) -> u64 {
        self.0.chunk()
    }
    fn write(&self, at: u64, frames: &[Frame]) {
        self.0.write(at, frames);
    }
    fn is_gone(&self) -> bool {
        self.0.is_gone()
    }
}

impl Drop for Loud {
    fn drop(&mut self) {
        // Perhaps there is a new one already.
        let mut all = self.1.speaker.0.lock().unwrap_or_else(PoisonError::into_inner);
        if all.get(&self.2).is_some_and(|w| w.number == self.3) {
            all.remove(&self.2);
            self.1.send(&ToBrowser::Sound { device: std::mem::take(&mut self.2), on: false });
        }
    }
}

impl Speaker for Outside {
    fn open(&self, device: &str) -> Option<Arc<dyn Device>> {
        let (slot, news) = &self.0.speaker;
        let mut all = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let number = self.0.next.fetch_add(1, Ordering::Relaxed);
        all.insert(device.into(), Wished { number, answer: None });
        self.0.send(&ToBrowser::Sound { device: device.into(), on: true });
        let is_open = |all: &mut HashMap<String, Wished>| all.get(device).is_some_and(|w| w.answer.is_none());
        let wait = news.wait_timeout_while(all, Duration::from_secs(3), is_open);
        let ring = wait.unwrap_or_else(PoisonError::into_inner).0.get_mut(device)?.answer.take()??;
        Some(Arc::new(Loud(ring, self.0.clone(), device.into(), number)))
    }
}

const REFUSED: &str = "a böngésző nem engedte";

const TOO_LONG: &str = "Ekkora adat egyben nem küldhető el.";

/// Whether the browser would not take it, with some room for the rest.
fn is_too_long(body: &[u8]) -> bool {
    body.len() > crate::sites::MAX_MESSAGE as usize - (1 << 20)
}

impl net::Remote for Outside {
    fn get(&self, r: &Request) -> Result<Response, Error> {
        let kind = match r.kind {
            net::Kind::Style => Kind::Style,
            net::Kind::Image => Kind::Image,
            net::Kind::Font => Kind::Font,
            net::Kind::Script => Kind::Script,
            net::Kind::Document => return Err(REFUSED.to_string().into()),
        };
        let page = r.referrer.ok_or_else(|| REFUSED.to_string())?.clone();
        match self.0.call(Call::Get { url: r.url.clone(), kind, page, reload: r.reload }) {
            Answer::Got { url, status, content_type, body, fresh_for } => Ok(Response {
                url,
                posted: false,
                status,
                content_type,
                body: body.0,
                fresh_for,
                framing: String::new(),
                rules: Default::default(),
                apart: false,
            }),
            Answer::Failed(why) => Err(why.into()),
            _ => Err(REFUSED.to_string().into()),
        }
    }

    fn fetch(&self, f: &Fetch, sink: &mut net::Sink) -> Result<(), String> {
        if f.body.as_ref().is_some_and(|b| is_too_long(b)) {
            return Err(TOO_LONG.into());
        }
        let c = &self.0;
        let id = c.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        c.flows.lock().unwrap_or_else(PoisonError::into_inner).insert(id, tx);
        let forget = |c: &Client| drop(c.flows.lock().unwrap_or_else(PoisonError::into_inner).remove(&id));
        c.send(&ToBrowser::Call {
            id,
            call: Call::Fetch {
                url: f.url.clone(),
                method: f.method.clone(),
                headers: f.headers.clone(),
                body: f.body.clone().map(Blob),
                credentials: f.credentials,
                cors: f.cors,
                page: f.page.clone(),
                manner: f.manner.clone(),
            },
        });
        // Without the other end, waiting below ends as well.
        let client = c.clone();
        f.brake.also(move || drop(client.flows.lock().unwrap_or_else(PoisonError::into_inner).remove(&id)));
        let stop = || {
            forget(c);
            c.send(&ToBrowser::Took { id, bytes: None });
        };
        loop {
            let Ok(answer) = rx.recv() else {
                stop();
                return Err(STOPPED.into());
            };
            let goes_on = match answer {
                Answer::Head { url, redirected, status, status_text, headers, kind } => {
                    let body = Vec::new();
                    sink(Flow::Head(Box::new(Fetched { url, redirected, status, status_text, headers, body, kind })))
                }
                Answer::Data(b) => {
                    let n = b.0.len() as u64;
                    let more = sink(Flow::Data(b.0));
                    c.send(&ToBrowser::Took { id, bytes: Some(n) });
                    more
                }
                end => {
                    forget(c);
                    return match end {
                        Answer::End => Ok(()),
                        Answer::Failed(why) => Err(why),
                        _ => Err(REFUSED.into()),
                    };
                }
            };
            if !goes_on {
                stop();
                return Ok(());
            }
        }
    }

    fn cookies(&self, url: &Url) -> String {
        let version = {
            let c = self.0.cookies();
            if let Some((_, t)) = c.known.get(url).filter(|k| k.0.elapsed() < COOKIES_FRESH) {
                return t.clone();
            }
            c.version
        };
        let Answer::Text(t) = self.0.call(Call::Cookies { page: url.clone() }) else { return String::new() };
        let mut c = self.0.cookies();
        // Otherwise something changed after the answer.
        if c.version == version {
            if c.known.len() > 50 {
                c.known.clear();
            }
            c.known.insert(url.clone(), (Instant::now(), t.clone()));
        }
        t
    }

    fn set_cookie(&self, text: &str, url: &Url) {
        // Nobody has to wait: whatever is asked next arrives after it.
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        self.0.send(&ToBrowser::Call { id, call: Call::SetCookie { page: url.clone(), text: text.into() } });
        self.0.cookies_changed();
    }

    fn part(&self, url: &Url, page: &Url, from: u64, length: u64) -> Result<Piece, String> {
        match self.0.call(Call::Part { url: url.clone(), page: page.clone(), from, length }) {
            Answer::Part { bytes, whole, total } => Ok(Piece { bytes: bytes.0.into(), whole, total }),
            Answer::Failed(why) => Err(why),
            _ => Err(REFUSED.into()),
        }
    }

    fn connect(&self, c: Connect, on: Listener) -> Box<dyn Line> {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        self.0.sockets.lock().unwrap_or_else(PoisonError::into_inner).insert(id, on);
        let action = SocketAction::Connect {
            url: c.url,
            page: c.page,
            protocols: c.protocols,
            way: c.way.map(|w| w.hashes.into_iter().map(Blob).collect()),
        };
        self.0.send(&ToBrowser::Socket { id, action });
        Box::new(Wire { client: self.0.clone(), id })
    }
}

impl speech::Speech for Outside {
    fn open(&self, tell: speech::Tell) -> Box<dyn speech::Speaker> {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        self.0.speakers.lock().unwrap_or_else(PoisonError::into_inner).insert(id, tell);
        Box::new(Voice { client: self.0.clone(), id })
    }
}

/// Speaks through the browser.
struct Voice {
    client: Arc<Client>,
    id: u64,
}

impl speech::Speaker for Voice {
    fn act(&self, a: speech::Action) {
        self.client.send(&ToBrowser::Speech { id: self.id, action: Some(a) });
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.client.speakers.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
        self.client.send(&ToBrowser::Speech { id: self.id, action: None });
    }
}

/// Devices that the browser has opened.
struct Taken {
    client: Arc<Client>,
    id: u64,
}

impl capture::Open for Taken {
    fn stop(&self, picture: bool) {
        self.client.send(&ToBrowser::Grab { id: self.id, action: Some(Hold::Stop(picture)) });
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.client.grabs.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
        self.client.send(&ToBrowser::Grab { id: self.id, action: None });
    }
}

/// The ways of a call, which only the browser may use.
struct Road {
    client: Arc<Client>,
    id: u64,
}

impl ways::Ways for Road {
    fn act(&self, a: ways::Act) {
        let step = match a {
            ways::Act::Open => Step::Open,
            ways::Act::Send(way, to, data) => Step::Send(way, to, Blob(data)),
            ways::Act::Find(n) => Step::Find(n),
            ways::Act::Name(way, n) => Step::Name(way, n),
            ways::Act::Line(way, to, n) => Step::Line(way, to, n),
        };
        self.client.send(&ToBrowser::Way { id: self.id, action: Some(step) });
    }
}

impl Drop for Road {
    fn drop(&mut self) {
        self.client.ways.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
        self.client.send(&ToBrowser::Way { id: self.id, action: None });
    }
}

/// A WebSocket that the browser holds.
struct Wire {
    client: Arc<Client>,
    id: u64,
}

impl Line for Wire {
    fn act(&self, a: Action) {
        let action = match a {
            Action::Deed(d) => SocketAction::Deed(d),
            Action::Text(t) => SocketAction::Text(t),
            Action::Data(d) => SocketAction::Data(Blob(d)),
            Action::Close(c, r) => SocketAction::Close(c, r),
        };
        self.client.send(&ToBrowser::Socket { id: self.id, action });
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.client.sockets.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
        self.client.send(&ToBrowser::Socket { id: self.id, action: SocketAction::HangUp });
    }
}

enum Event {
    Browser(ToSite),
    /// Pictures that move have another frame.
    Moved,
    Loaded {
        tab: u64,
        doc: u64,
        page: Arc<Page>,
        view: Box<View>,
    },
    /// Everything the page needs at first has arrived.
    Settled {
        tab: u64,
        doc: u64,
    },
    /// Images arrived or were decoded.
    Changed,
    Script {
        tab: u64,
        doc: u64,
        output: Box<Output>,
    },
}

/// The left button went down on the page.
struct Press {
    at: (f32, f32),
    link: Option<(NodeId, Url)>,
    /// The mouse moved far enough to select text.
    dragged: bool,
    /// Not if the page wants the mouse for itself.
    selects: bool,
}

struct Tab {
    doc: u64,
    /// The address with its fragment.
    url: Url,
    page: Arc<Page>,
    /// Dropped when the tab stays in the background; rebuilt in milliseconds.
    view: Option<View>,
    viewport: Viewport,
    scale: f32,
    visible: bool,
    hidden_since: Instant,
    scroll: f32,
    /// Scrolled boxes inside the page.
    scrolls: Scrolls,
    /// Scrolling that is under way.
    glide: Option<Glide>,
    /// The user has scrolled this, which has to come to rest somewhere.
    /// With where it came from, if it should go on in that direction.
    rest_due: Option<Resting>,
    /// What scripts have written to the console last, for the inspector.
    said: VecDeque<(String, String)>,
    /// The inspector is open, the mouse chooses an element for it, and it
    /// wants to show this one, with these margins.
    inspected: bool,
    picking: bool,
    light: Option<(NodeId, [f32; 4])>,
    /// What the wheel is doing, where pages are turned.
    turn: Option<Turn>,
    session: Session,
    /// Runs the scripts of the page, if it has any.
    script: Option<Script>,
    /// Where selecting started and where it is now.
    selection: Option<(Spot, Spot)>,
    /// It has asked for game controllers.
    pads: bool,
    /// The cursor in a text of the page, from the corner of the page.
    caret: Option<([f32; 4], Color)>,
    /// Text to look for, and the current match.
    find: Option<(String, Option<usize>)>,
    found: usize,
    /// Position in CSS pixels; `None` outside of the page.
    mouse: Option<(f32, f32)>,
    modifiers: Modifiers,
    link: Option<(NodeId, Url)>,
    control: Option<(NodeId, Control)>,
    cursor: Cursor,
    press: Option<Press>,
    /// Time, place and number of quick successive clicks.
    clicks: (Instant, (f32, f32), u32),
    /// Questions of the page that wait for the user.
    dialogs: HashMap<u64, Sender<Option<String>>>,
    /// The page inside of this one that wants files.
    choosing: Option<u64>,
    /// After resizing, other images may be visible.
    images_due: Option<Instant>,
    /// Needs to be drawn.
    dirty: bool,
    /// A film has another picture; the places of all films in the last one.
    film: bool,
    films: Vec<Rect>,
    /// Boxes that can only be drawn whole.
    glass: Vec<paint::Glass>,
    /// How many films and glasses there were when all was painted.
    known_films: usize,
    /// Boxes that take long to paint.
    stash: paint::Stash,
    /// What else is different, if not everything is.
    part: Parts,
    /// How far everything else has moved down since then, in device pixels.
    shift: i32,
    look: Look,
    /// Set for a page in a frame.
    inside: Option<Inside>,
    /// What the script was told about the keyboard.
    focused: (bool, bool),
    /// The browser puts this page into a frame of another process.
    framed: bool,
    /// Where all frames were in the last picture.
    places: Vec<paint::Place>,
    /// Some of them are drawn elsewhere.
    counted: bool,
    /// The frame that has the keyboard, the one under the mouse, and the one
    /// where a button is held, with its place.
    focus: Option<u64>,
    over: Option<Arc<Surface>>,
    held: Option<(Arc<Surface>, (f32, f32))>,
}

struct Sheet {
    paper: Paper,
    /// The browser has not taken over the last picture yet.
    unseen: bool,
}

/// Pages in frames that run on the same thread as the page around them are
/// tabs as well, with numbers that the browser never uses.
const INNER: u64 = 1 << 63;

/// Where such a page belongs.
struct Inside {
    /// The tab and its document, as the browser knows them.
    root: (u64, u64),
    /// The page around.
    up: u64,
    surface: Arc<Surface>,
}

type Early = Arc<Mutex<Vec<Foreseen>>>;

/// A film in a window of its own.
struct SmallFilm {
    tab: u64,
    film: Arc<player::Surface>,
    /// There is a picture that has not been drawn yet.
    is_new: bool,
}

struct Site {
    engine: Arc<Engine>,
    client: Arc<Client>,
    events: Sender<Event>,
    tabs: HashMap<u64, Tab>,
    /// Documents on their way: by tab.
    opening: HashMap<u64, Open>,
    /// Files for pages that are still on their way.
    early: HashMap<u64, (Url, Early)>,
    /// Where to draw the pages that can be seen.
    papers: HashMap<u64, Sheet>,
    small: Option<SmallFilm>,
    /// The page in which the menu was asked for.
    menu_in: u64,
    next_dialog: u64,
    /// Something glides, which has to be drawn.
    moved: bool,
    console: bool,
    confined: bool,
}

pub fn main() -> ExitCode {
    let Ok((mut from, to)) = os::pipes() else { return ExitCode::FAILURE };
    let confined = os::confine();
    os::exact_clock();
    let Ok(ToSite::Hello(hello)) = wire::read(&mut from) else { return ExitCode::FAILURE };
    fastshark_engine::time::set_zone(hello.zone.clone());
    fastshark_engine::page::set_screen(hello.screen);
    fastshark_engine::css::color::prefer_dark(hello.dark);
    let client = Arc::new(Client {
        out: Mutex::new(to),
        waiting: Mutex::default(),
        flows: Mutex::default(),
        next: AtomicU64::new(1),
        sockets: Mutex::default(),
        speakers: Mutex::default(),
        ways: Mutex::default(),
        grabs: Mutex::default(),
        films: Mutex::default(),
        drawers: Mutex::default(),
        cookies: Mutex::default(),
        stored: Mutex::default(),
        speaker: Speakers::default(),
    });
    client.send(&ToBrowser::Confined(confined));
    let line = client.clone();
    let _ = worker::OUTSIDE.set(Box::new(move |port, p| line.send(&ToBrowser::Port { port, parcel: mail_of(p) })));
    let _ = fastshark_engine::RELEASE.set(os::release_memory);
    fastshark_engine::script::ANNOUNCES.store(cfg!(windows), std::sync::atomic::Ordering::Relaxed);
    if hello.films {
        let line = client.clone();
        let _ = hard::MACHINES.set(Box::new(move |kind, size| line.film(kind, size)));
        let line = client.clone();
        let _ = hard::CODERS.set(Box::new(move |wish| line.film_maker(wish)));
    }
    let line = client.clone();
    let _ = ways::HOST.set(Box::new(move |tell| {
        let id = line.next.fetch_add(1, Ordering::Relaxed);
        line.ways.lock().unwrap_or_else(PoisonError::into_inner).insert(id, tell);
        Some(Box::new(Road { client: line.clone(), id }))
    }));
    let line = client.clone();
    let _ = capture::HOST.set(Box::new(move |page, wish, tell| {
        let id = line.next.fetch_add(1, Ordering::Relaxed);
        line.grabs.lock().unwrap_or_else(PoisonError::into_inner).insert(id, tell);
        line.send(&ToBrowser::Grab { id, action: Some(Hold::Open(page.clone(), wish)) });
        Some(Box::new(Taken { client: line.clone(), id }))
    }));
    let line = client.clone();
    let _ = capture::KEEPS
        .set(Box::new(move |page| matches!(line.call(Call::Keeps { page: page.clone() }), Answer::Number(1))));
    let line = client.clone();
    let _ = capture::VISIT.set(Box::new(move |page, to| {
        matches!(line.call(Call::Visit { page: page.clone(), to: to.clone() }), Answer::Number(1))
    }));
    let line = client.clone();
    let _ = capture::DEVICES.set(Box::new(move |page| {
        let Answer::Devices(all) = line.call(Call::Devices { page: page.clone() }) else { return Vec::new() };
        let kind = |k| match k {
            0 => capture::Kind::Microphone,
            1 => capture::Kind::Camera,
            3 => capture::Kind::Place,
            4 => capture::Kind::Clipboard,
            5 => capture::Kind::Notes,
            _ => capture::Kind::Speaker,
        };
        all.into_iter().map(|d| capture::Device { kind: kind(d.kind), id: d.id, name: d.name }).collect()
    }));
    if hello.gl {
        let line = client.clone();
        let _ = gl::HOST.set(Box::new(move |second, given, size, tell| line.draw(second, given, size, tell)));
    }
    let line = client.clone();
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        before(p);
        // Whoever holds the line now may be the one that is broken.
        if let Ok(mut out) = line.out.try_lock() {
            let _ = wire::write(&mut *out, &ToBrowser::Broken(p.to_string()));
        }
    }));
    let (events, inbox) = channel();
    let tx = events.clone();
    // Lays out pages as well, which takes stack.
    let line = client.clone();
    let main = std::thread::Builder::new().name("site".into()).stack_size(STACK_SIZE).spawn(move || {
        // A mistake here leaves nothing in a known state.
        let work = std::panic::AssertUnwindSafe(|| Site::new(*hello, line, events, confined).run(&inbox));
        if std::panic::catch_unwind(work).is_err() {
            std::process::exit(101);
        }
    });
    if main.is_err() {
        return ExitCode::FAILURE;
    }
    loop {
        match wire::read(&mut from) {
            Ok(ToSite::Reply { id, answer }) => client.answered(id, answer),
            Ok(ToSite::Socket { id, event }) => client.heard(id, event),
            Ok(ToSite::Speech { id, event }) => client.spoken(id, event),
            Ok(ToSite::Way { id, news }) => client.moved(id, news),
            Ok(ToSite::Grab { id, event }) => client.grabbed(id, event),
            // Elsewhere memory has to be taken in the order in which it came.
            Ok(ToSite::Film { id, event }) if cfg!(windows) || !matches!(event, film::Event::Ready { .. }) => {
                client.filmed(id, event);
            }
            Ok(ToSite::Gl { id, event }) if cfg!(windows) || !matches!(event, gpu::Event::Room { .. }) => {
                client.drawn(id, event);
            }
            Ok(ToSite::Cookies) => client.cookies_changed(),
            Ok(ToSite::Screen(size)) => fastshark_engine::page::set_screen(size),
            Ok(ToSite::Cleared) => client.stored().values().for_each(|m| m.forget()),
            Ok(m) => {
                let _ = tx.send(Event::Browser(m));
            }
            // The browser is gone.
            Err(_) => std::process::exit(0),
        }
    }
}

impl Site {
    fn new(hello: Hello, client: Arc<Client>, events: Sender<Event>, confined: bool) -> Site {
        let mut engine = Engine::with_fonts(IMAGE_BUDGET[0], FontContext::from_installed(hello.fonts));
        engine.net.language = hello.language;
        engine.net.remote = Some(Arc::new(Outside(client.clone())));
        let line = client.clone();
        engine.storage = Arc::new(Storage::remote(move |c| line.store(None, c)));
        let line = client.clone();
        engine.depot = Arc::new(Depot::remote(move |origin, c| line.file(origin, c)));
        engine.speech = Some(Arc::new(Outside(client.clone())));
        engine.mixer = Mixer::new(Some(Box::new(Outside(client.clone()))));
        let line = client.clone();
        let copier = move |tab, part, f: &[Frame]| {
            line.send(&ToBrowser::Heard { tab, part, sound: Blob(crate::capture::packed(f)) });
        };
        engine.mixer.set_copier(Box::new(copier));
        if !hello.patient {
            let wake = Mutex::new(events.clone());
            engine.images.decode_in_background(move || {
                let _ = wake.lock().unwrap_or_else(PoisonError::into_inner).send(Event::Changed);
            });
            let wake = Mutex::new(events.clone());
            engine.images.move_pictures(move || {
                let _ = wake.lock().unwrap_or_else(PoisonError::into_inner).send(Event::Moved);
            });
        }
        Site {
            engine: engine.shared(),
            client,
            events,
            tabs: HashMap::new(),
            opening: HashMap::new(),
            early: HashMap::new(),
            papers: HashMap::new(),
            small: None,
            menu_in: 0,
            next_dialog: 0,
            moved: false,
            console: hello.console,
            confined,
        }
    }

    fn run(&mut self, inbox: &Receiver<Event>) {
        loop {
            let next = self.tick();
            if std::mem::take(&mut self.moved) {
                self.show();
            }
            let first = match waiting::receive(inbox, next.map(|at| at.saturating_duration_since(Instant::now()))) {
                Ok(e) => e,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            self.handle(first);
            // All that is waiting goes into one picture.
            while let Ok(e) = inbox.try_recv() {
                self.handle(e);
            }
            self.show();
        }
    }

    /// Does what is due. Returns when to look again.
    fn tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        let mut later = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        for t in self.tabs.values_mut() {
            if !t.visible && t.view.is_some() {
                let due = t.hidden_since + HIBERNATE_AFTER;
                if due <= now {
                    t.view = None;
                    t.stash = Default::default();
                } else {
                    later(due);
                }
            }
            if t.glide.is_some() {
                self.moved = true;
                t.glide_on(now).into_iter().for_each(&mut later);
            }
            match t.rest_due {
                Some((_, _, due)) if due > now => later(due),
                Some((n, from, _)) => {
                    t.rest_due = None;
                    self.moved = true;
                    t.come_to_rest(n, from);
                    t.glide_on(now).into_iter().for_each(&mut later);
                }
                None => {}
            }
            match t.images_due {
                Some(due) if due <= now => {
                    t.images_due = None;
                    let (engine, page, viewport) = (self.engine.clone(), t.page.clone(), t.viewport);
                    let (state, events) = (t.session.state.clone(), self.events.clone());
                    std::thread::spawn(move || load_resources(&engine, &page, viewport, &state, &events));
                }
                Some(due) => later(due),
                None => {}
            }
        }
        paint::spare::tidy(now).into_iter().for_each(&mut later);
        next
    }

    fn handle(&mut self, e: Event) {
        match e {
            Event::Browser(m) => self.command(m),
            Event::Loaded { tab, doc, page, view } => self.loaded(tab, doc, page, *view),
            Event::Settled { tab, doc } => {
                if let Some(t) = self.tabs.get(&tab).filter(|t| t.doc == doc) {
                    t.tell(Input::Settled);
                    if t.script.is_none() {
                        self.client.event(tab, doc, TabEvent::Loaded);
                    }
                }
            }
            Event::Changed => {
                for t in self.tabs.values_mut().filter(|t| t.visible) {
                    t.tell(Input::Resources);
                    t.dirty = true;
                }
            }
            Event::Moved => self.tabs.values_mut().filter(|t| t.visible).for_each(|t| t.film = true),
            Event::Script { tab, doc, output } => {
                if self.tabs.get(&tab).is_some_and(|t| t.doc == doc) {
                    self.output(tab, *output);
                }
            }
        }
    }

    fn command(&mut self, m: ToSite) {
        match m {
            ToSite::Buffer { tab, id, width, height, handle } => {
                self.papers.remove(&tab);
                if let Some(s) = self.small.as_mut().filter(|_| tab == SMALL) {
                    s.is_new = true;
                }
                if let Some(paper) = Paper::new(id, width, height, handle) {
                    self.papers.insert(tab, Sheet { paper, unseen: false });
                }
                if let Some(t) = self.tabs.get_mut(&tab) {
                    t.dirty = true;
                }
            }
            ToSite::Port { port, parcel } => worker::from_outside(port, parcel_of(parcel)),
            ToSite::Sound { device, rate, handle } => {
                let ring = if rate > 0 { Ring::open(rate, handle) } else { None };
                let mut all = self.client.speaker.0.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(w) = all.get_mut(&device) {
                    w.answer = Some(ring);
                }
                drop(all);
                self.client.speaker.1.notify_all();
            }
            ToSite::Listen(tabs) => self.engine.mixer.copy(tabs),
            ToSite::NoBuffer { tab } => {
                self.papers.remove(&tab);
                if self.papers.is_empty() {
                    self.engine.images.forget();
                    self.engine.fonts.forget();
                }
            }
            ToSite::Open(o) => self.open(*o),
            ToSite::Early { tab, url, content_type, start } => self.foresee(tab, url, content_type, start.0),
            ToSite::Cancel { tab } => {
                self.opening.remove(&tab);
                self.early.remove(&tab);
            }
            ToSite::Close { tab } => {
                self.opening.remove(&tab);
                self.early.remove(&tab);
                self.papers.remove(&tab);
                self.client.stored().remove(&Some(tab));
                self.drop_tab(tab);
            }
            ToSite::Tab { tab, input: TabInput::Shown } => {
                self.papers.get_mut(&tab).into_iter().for_each(|p| p.unseen = false);
            }
            ToSite::Tab { tab, input: TabInput::Small(what) } => {
                // The browser does not know frames in here.
                let tab = match what {
                    script::Small::Start if self.tabs.contains_key(&self.menu_in) => self.menu_in,
                    script::Small::Start => tab,
                    _ => self.small.as_ref().map_or(tab, |s| s.tab),
                };
                if let script::Small::Closed(_) = what {
                    self.small = None;
                }
                self.input(tab, TabInput::Small(what));
            }
            ToSite::Tab { tab, input } => self.input(tab, input),
            ToSite::Report { id } => self.client.send(&ToBrowser::Report { id, report: self.report() }),
            ToSite::Serve { id, url } => {
                let (engine, client) = (self.engine.clone(), self.client.clone());
                let work = move || {
                    let page = engine.services.open(&engine, &url).map(|f| {
                        let r = services::document(&url, f);
                        Served {
                            url: r.url,
                            status: r.status,
                            content_type: r.content_type,
                            body: Blob(r.body),
                            rules: r.rules,
                        }
                    });
                    client.send(&ToBrowser::Served { id, page });
                };
                let _ = std::thread::Builder::new().name("serve".into()).stack_size(1 << 20).spawn(work);
            }
            ToSite::Ping => self.client.send(&ToBrowser::Pong),
            ToSite::Crash => crash(),
            ToSite::TryEscape { file, address, other } => {
                let worked = try_escape(&self.client, &file, &address, &other);
                self.client.send(&ToBrowser::Escaped(worked));
            }
            ToSite::Pads(all) => {
                self.tabs.values_mut().filter(|t| t.pads).for_each(|t| t.tell(Input::Pads(all.clone())));
            }
            ToSite::Dark(yes) => {
                fastshark_engine::css::color::prefer_dark(yes);
                // Pages without scripts look different when they are loaded again.
                self.tabs.values_mut().for_each(|t| t.tell(Input::Scheme));
            }
            ToSite::Film { id, event } => self.client.filmed(id, event),
            ToSite::Gl { id, event } => self.client.drawn(id, event),
            ToSite::Hello(_)
            | ToSite::Reply { .. }
            | ToSite::Socket { .. }
            | ToSite::Speech { .. }
            | ToSite::Way { .. }
            | ToSite::Grab { .. }
            | ToSite::Cookies
            | ToSite::Cleared
            | ToSite::Screen(_) => {}
        }
    }

    // ---- Documents ----

    fn foresee(&mut self, tab: u64, url: Url, content_type: String, start: Vec<u8>) {
        let e = self.early.entry(tab).or_insert_with(|| (url.clone(), Arc::default()));
        if e.0 != url {
            *e = (url.clone(), Arc::default());
        }
        let (engine, kept) = (self.engine.clone(), e.1.clone());
        let work = move || {
            let all = page::foresee(&engine, &url, &content_type, &start);
            kept.lock().unwrap_or_else(PoisonError::into_inner).extend(all);
        };
        let _ = std::thread::Builder::new().name("early".into()).stack_size(STACK_SIZE).spawn(work);
    }

    fn open(&mut self, mut o: Open) {
        let body = std::mem::take(&mut o.body);
        let (engine, events) = (self.engine.clone(), self.events.clone());
        let (tab, doc, viewport) = (o.tab, o.doc, o.viewport);
        let response = Response {
            url: o.url.clone(),
            posted: o.posted,
            status: o.status,
            content_type: o.content_type.clone(),
            body: Arc::try_unwrap(body).unwrap_or_else(|b| Blob::clone(&b)).0,
            fresh_for: Duration::ZERO,
            framing: String::new(),
            rules: std::mem::take(&mut o.rules),
            apart: false,
        };
        let url = o.url.clone();
        self.opening.insert(tab, o);
        let work = move || {
            let open = std::panic::AssertUnwindSafe(|| page::open(&engine, response));
            let page = match std::panic::catch_unwind(open) {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => page::error_page(&engine, &url, &e.to_string()),
                Err(_) => page::error_page(&engine, &url, "Belső hiba történt az oldal feldolgozása közben."),
            };
            // Lay it out here already, so the other tabs never wait for it.
            let view = Box::new(page.view(&engine, viewport, &Default::default()));
            let _ = events.send(Event::Loaded { tab, doc, page: page.clone(), view });
            load_resources(&engine, &page, viewport, &Default::default(), &events);
            let _ = events.send(Event::Settled { tab, doc });
        };
        let _ = std::thread::Builder::new().name("load".into()).stack_size(STACK_SIZE).spawn(work);
    }

    fn loaded(&mut self, id: u64, doc: u64, page: Arc<Page>, view: View) {
        // Otherwise closed, or navigated elsewhere in the meantime.
        if self.opening.get(&id).is_none_or(|o| o.doc != doc) {
            return;
        }
        let Some(o) = self.opening.remove(&id) else { return };
        self.early.remove(&id);
        fastshark_engine::page::set_density(o.scale);
        self.fit_images(id, o.viewport, o.scale);
        let mut t = Tab::new(doc, o.url.clone(), page.clone(), o.viewport, o.scale, o.visible);
        (t.view, t.scroll, t.framed) = (Some(view), o.scroll, o.around.is_some());
        if t.framed {
            t.focused = (false, false);
        }
        t.mouse = self.tabs.get(&id).and_then(|t| t.mouse);
        freeze::to_state(&o.kept, Arc::make_mut(&mut t.session.state), &page.doc);
        // The scripts of the page before end here.
        self.drop_tab(id);
        if o.scripts && (o.tools || script::is_needed(&page)) {
            let (client, events) = (self.client.clone(), Mutex::new(self.events.clone()));
            let sink = move |output| {
                let events = events.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = events.send(Event::Script { tab: id, doc, output: Box::new(output) });
            };
            let setup = Setup {
                tab: id,
                viewport: o.viewport,
                scale: o.scale,
                visible: o.visible,
                url: o.url.clone(),
                referrer: o.referrer,
                history: o.history,
                storage: Arc::new(Storage::remote(move |c| client.store(Some(id), c))),
                verify: false,
                worker: None,
                files: Default::default(),
                kept: freeze::for_script(&o.kept),
                around: o.around,
                opener: o.opener,
            };
            t.script = script::start(self.engine.clone(), page.clone(), setup, Arc::new(sink));
        }
        self.client.event(id, doc, TabEvent::Opened { scripted: t.script.is_some() });
        if let Some((secs, url)) = &page.refresh {
            // A page that sends the visitor to itself must not keep the computer busy.
            let secs = if *url == page.url { secs.max(1.0) } else { *secs };
            self.client.event(id, doc, TabEvent::Refresh(secs, url.clone()));
        }
        let fresh = o.scroll == 0.0;
        self.tabs.insert(id, t);
        self.look_after(id, |s, t| {
            t.scroll = t.scroll.min(t.max_scroll());
            if fresh {
                t.scroll_to_fragment(&s.engine);
            }
            t.update_hover();
        });
    }

    /// Forgets a page and those in its frames.
    fn drop_tab(&mut self, id: u64) {
        self.tabs.remove(&id);
        self.tabs.retain(|_, t| t.inside.as_ref().is_none_or(|i| i.root.0 != id));
        self.small.take_if(|s| !self.tabs.contains_key(&s.tab));
    }

    /// Tells the browser what a page wants. For it, the pages in frames here
    /// are one with the page around.
    fn event(&self, id: u64, t: &Tab, e: TabEvent) {
        let (id, doc) = t.inside.as_ref().map_or((id, t.doc), |i| i.root);
        self.client.event(id, doc, e);
    }

    /// Runs `f` with a tab and the rest of the site.
    fn look_after<T>(&mut self, id: u64, f: impl FnOnce(&mut Site, &mut Tab) -> T) -> Option<T> {
        let mut t = self.tabs.remove(&id)?;
        let result = f(self, &mut t);
        self.tabs.insert(id, t);
        Some(result)
    }
}

// ---- Input and scripts ----

impl Site {
    /// As many pictures as this page has room for.
    fn fit_images(&self, id: u64, v: Viewport, scale: f32) {
        if id < crate::frames::FIRST {
            let screen = (v.width * v.height * scale * scale) as usize * 4;
            self.engine.images.set_budget((screen * 4).clamp(IMAGE_BUDGET[0], IMAGE_BUDGET[1]));
        }
    }

    fn input(&mut self, id: u64, i: TabInput) {
        if let TabInput::Viewport(v, scale) = &i {
            fastshark_engine::page::set_density(*scale);
            self.fit_images(id, *v, *scale);
        }
        if let (TabInput::Viewport(v, scale), Some(o)) = (&i, self.opening.get_mut(&id)) {
            (o.viewport, o.scale) = (*v, *scale);
        }
        if let (TabInput::Visible(v), Some(o)) = (&i, self.opening.get_mut(&id)) {
            o.visible = *v;
        }
        if let TabInput::Find(_) | TabInput::FindAt(_) | TabInput::FindEnd = i {
            return self.seek(id, i);
        }
        // The keyboard belongs to the frame that was clicked last.
        let mut id = id;
        if matches!(
            i,
            TabInput::Key(_)
                | TabInput::KeyUp(_)
                | TabInput::Paste(_)
                | TabInput::Copy { .. }
                | TabInput::SelectAll
                | TabInput::Selected
        ) {
            while let Some(f) = self.tabs.get(&id).and_then(|t| t.focus).filter(|f| self.tabs.contains_key(f)) {
                id = f;
            }
        }
        self.look_after(id, |s, t| s.tab_input(id, t, i));
    }

    /// A page and those in its frames that this process makes, as they are gone
    /// through when something is looked for.
    fn parts(&self, id: u64) -> Vec<u64> {
        let is_in = |t: &Tab| t.inside.as_ref().is_some_and(|i| i.root.0 == id);
        let mut inner: Vec<u64> = self.tabs.iter().filter(|(_, t)| is_in(t)).map(|(id, _)| *id).collect();
        inner.sort_unstable();
        [id].into_iter().filter(|id| self.tabs.contains_key(id)).chain(inner).collect()
    }

    /// Looks for something in a page and its frames.
    fn seek(&mut self, id: u64, i: TabInput) {
        let parts = self.parts(id);
        match i {
            TabInput::Find(query) => {
                let mut first = None;
                for (at, part) in parts.into_iter().enumerate() {
                    let found = self.look_after(part, |s, t| t.find_changed(&s.engine, query.clone())).flatten();
                    let before: usize = self.parts(id)[..at].iter().map(|p| self.tabs[p].found).sum();
                    first = first.or(found.map(|i| before + i));
                }
                // For frames of other processes the window says when it is their turn.
                if first.is_some() && self.tabs.get(&id).is_some_and(|t| !t.framed) {
                    self.seek(id, TabInput::FindAt(first));
                }
            }
            TabInput::FindAt(mut to) => {
                for part in parts {
                    let count = self.tabs.get(&part).map_or(0, |t| t.found);
                    let here = to.filter(|i| *i < count);
                    to = if here.is_some() { None } else { to.map(|i| i - count) };
                    self.look_after(part, |s, t| t.find_go(&s.engine, here));
                    let mut at = here.map(|_| part);
                    while let Some(i) = at.and_then(|p| self.tabs.get(&p)).and_then(|t| t.inside.as_ref()) {
                        let (up, number) = (i.up, i.surface.number);
                        if let Some(t) = self.tabs.get(&up) {
                            t.tell(Input::ToFrame(number));
                        }
                        at = Some(up);
                    }
                }
            }
            _ => {
                for part in parts {
                    self.look_after(part, |s, t| t.find_end(&s.engine));
                }
            }
        }
    }

    /// Hands what the mouse does on to the frame under it. Returns whether
    /// there was one, and whether the page there has scrolled.
    fn pass_into(&mut self, id: u64, t: &mut Tab, i: &TabInput) -> Option<bool> {
        let (n, kind, x, y) = match *i {
            TabInput::Mouse { n, kind, x, y, .. } => (n, kind, x, y),
            TabInput::Wheel { n, x, y, .. } => (n, MouseKind::Move, x, y),
            _ => return None,
        };
        if t.picking {
            return None;
        }
        t.ensure_view(&self.engine);
        let hit = match &t.held {
            Some((s, at)) => Some((s.clone(), (x - at.0, y - at.1))),
            None if kind == MouseKind::Leave => None,
            None => t.view.as_ref().and_then(|v| v.layout.hit(x, y, t.scroll, &t.scrolls).frame),
        };
        let hit = hit.filter(|(s, _)| !matches!(s.shown(), Shown::Nothing));
        let is_new = t.over.as_ref().map(|s| s.number) != hit.as_ref().map(|h| h.0.number);
        if is_new && let Some(old) = t.over.take() {
            match old.shown() {
                Shown::Remote(f, _) => self.event(id, t, TabEvent::Left(f)),
                _ => {
                    let (kind, modifiers) = (MouseKind::Leave, t.modifiers);
                    let left = TabInput::Mouse { n: 0, kind, x: -1.0, y: -1.0, button: 0, modifiers };
                    self.input(old.number | INNER, left);
                }
            }
        }
        if kind == MouseKind::Down {
            t.focus = None;
        }
        if hit.is_none() && kind == MouseKind::Down {
            self.mine(id, t);
        }
        let (surface, at) = hit?;
        if is_new {
            // The page around hears that the mouse is over the element.
            t.over = Some(surface.clone());
            t.mouse = Some((x, y));
            t.update_hover();
            t.send_mouse(MouseKind::Move, 0);
        }
        match kind {
            MouseKind::Down => {
                t.held = Some((surface.clone(), (x - at.0, y - at.1)));
                t.select(None);
                t.tell(Input::IntoFrame(surface.number));
            }
            MouseKind::Up => t.held = None,
            _ => {}
        }
        let mut i = i.clone();
        if let TabInput::Mouse { x, y, .. } | TabInput::Wheel { x, y, .. } = &mut i {
            (*x, *y) = at;
        }
        if let Shown::Remote(f, _) = surface.shown() {
            self.event(id, t, TabEvent::Pass(n, f));
            return Some(true);
        }
        let key = surface.number | INNER;
        if kind == MouseKind::Down {
            t.focus = Some(key);
            t.set_focused(true, false, true);
        }
        match i {
            TabInput::Wheel { .. } => self.look_after(key, |s, t| s.wheel(key, t, i)),
            i => {
                self.input(key, i);
                Some(true)
            }
        }
    }

    /// The user has clicked on this page itself, so it gets the keyboard. The
    /// others learn of it.
    fn mine(&mut self, id: u64, t: &mut Tab) {
        if t.focused.1 {
            return;
        }
        t.set_focused(true, true, false);
        let (root, doc) = t.inside.as_ref().map_or((id, t.doc), |i| i.root);
        self.leave_inside(root, true);
        self.client.event(root, doc, TabEvent::Mine);
    }

    /// No page in a frame of this one has the keyboard any more, except for
    /// those that are being asked at the moment.
    fn leave_inside(&mut self, root: u64, other: bool) {
        let inner = self.tabs.values_mut().filter(|t| t.inside.as_ref().is_some_and(|i| i.root.0 == root));
        inner.for_each(|t| t.set_focused(false, false, other));
    }

    /// Returns whether something has scrolled.
    fn wheel(&mut self, id: u64, t: &mut Tab, i: TabInput) -> bool {
        if self.pass_into(id, t, &i) == Some(true) {
            return true;
        }
        let TabInput::Wheel { x, y, dx, dy, smooth, modifiers, .. } = i else { return false };
        // With Shift, a plain wheel goes sideways.
        let (dx, dy) = if modifiers.shift && dx == 0.0 { (dy, 0.0) } else { (dx, dy) };
        (t.mouse, t.modifiers) = (Some((x, y)), modifiers);
        t.send_mouse(MouseKind::Wheel(dx as i32, dy as i32), 0);
        t.scroll_inner(dx, dy, smooth) || t.turns_page(Document::ROOT, (dx, dy), smooth) || {
            let old = t.goal(Document::ROOT);
            t.user_scrolls_to((old.0 + dx, old.1 + dy), smooth)
        }
    }

    fn tab_input(&mut self, id: u64, t: &mut Tab, i: TabInput) {
        match i {
            TabInput::Viewport(v, scale) => {
                (t.viewport, t.scale, t.dirty) = (v, scale, true);
                t.tell(Input::Viewport(v, scale));
            }
            TabInput::Visible(v) => {
                if t.visible && !v {
                    t.hidden_since = Instant::now();
                    (t.link, t.press, t.mouse) = (None, None, None);
                }
                (t.visible, t.dirty) = (v, v);
                t.tell(Input::Visible(v));
                for inner in self.tabs.values_mut().filter(|t| t.inside.as_ref().is_some_and(|i| i.root.0 == id)) {
                    if inner.visible && !v {
                        inner.hidden_since = Instant::now();
                    }
                    inner.visible = v;
                }
            }
            // The frame that was clicked last gets it back.
            TabInput::Focused(true, true, _) if t.focus.is_some_and(|f| self.tabs.contains_key(&f)) => {
                t.set_focused(true, false, true);
                self.input(t.focus.unwrap_or_default(), i);
            }
            TabInput::Focused(has, own, other) => {
                t.set_focused(has, own, other);
                if !own {
                    self.leave_inside(id, other);
                }
            }
            i @ TabInput::Mouse { .. } if self.pass_into(id, t, &i).is_some() => {}
            TabInput::Mouse { kind, x, y, button, modifiers, .. } => {
                t.modifiers = modifiers;
                t.mouse = (kind != MouseKind::Leave).then_some((x, y));
                self.mouse(id, t, kind, button);
            }
            i @ TabInput::Wheel { dy, .. } => {
                if !self.wheel(id, t, i) && t.framed {
                    self.event(id, t, TabEvent::Unscrolled(dy));
                }
            }
            TabInput::ScrollBy(dy, smooth) => {
                let (x, y) = t.goal(Document::ROOT);
                t.user_scrolls_to((x, y + dy), smooth);
            }
            TabInput::Key(k) if t.script.is_some() => t.tell(Input::Key(k)),
            TabInput::Key(k) if k.ask != 0 => self.event(id, t, TabEvent::Unused(k.ask)),
            TabInput::Key(k) => {
                t.dirty |= t.session.used(false);
                let effect = t.session.key(&t.page.doc, &k);
                if !self.follow_up(id, t, effect) {
                    t.page_key(&k);
                }
            }
            TabInput::KeyUp(k) => t.tell(Input::KeyUp(k)),
            TabInput::Paste(clip) => {
                if t.script.is_some() {
                    t.tell(Input::Paste(clip));
                } else if let Some(f) = &mut t.session.field {
                    f.text.insert(clip.text.as_deref().unwrap_or_default());
                    t.session.edited();
                    t.dirty = true;
                }
            }
            TabInput::Copy { cut } => {
                if t.script.is_some() {
                    return t.tell(Input::Copy { cut });
                }
                let text = match t.session.copy(&t.page.doc, cut) {
                    Some(text) => {
                        t.dirty = true;
                        text
                    }
                    None => t.selected_text(&self.engine),
                };
                if let Some(text) = text {
                    self.event(id, t, TabEvent::Copy(script::Clip::text(text)));
                }
            }
            TabInput::SelectAll => {
                if t.in_script_field() || t.edits() {
                    t.tell(Input::SelectAll);
                } else if let Some(f) = &mut t.session.field {
                    f.text.focus();
                } else if let Some((text, _)) = t.text(&self.engine) {
                    let doc = t.page.doc.clone();
                    let all = text.all().map(|(a, b)| (text.spot(a, &doc), text.spot(b, &doc)));
                    t.select(all);
                }
                t.dirty = true;
            }
            TabInput::Went { url, key, scroll } => {
                t.url = url.clone();
                t.tell(Input::Went { url, key });
                match scroll {
                    Some(y) => t.scroll_to(y),
                    None => t.scroll_to_fragment(&self.engine),
                }
            }
            TabInput::HistoryLength(n) => t.tell(Input::HistoryLength(n)),
            TabInput::Stored { key, old, new, url } => t.tell(Input::Stored { key, old, new, url }),
            // See `seek`.
            TabInput::Find(_) | TabInput::FindAt(_) | TabInput::FindEnd => {}
            TabInput::ToFrame(number) => t.tell(Input::ToFrame(number)),
            TabInput::Selected => {
                let text = t.selected_text(&self.engine).filter(|s| s.len() < 100 && !s.contains('\n'));
                self.event(id, t, TabEvent::Selected(text.unwrap_or_default()));
            }
            TabInput::Answer { id, value } => {
                if let Some(answer) = t.dialogs.remove(&id) {
                    let _ = answer.send(value);
                }
            }
            TabInput::Dropped(x, y, files) => t.tell(Input::Dropped(x, y, picked(files))),
            TabInput::Chosen(files) => {
                let files = Input::Chosen(picked(files));
                match t.choosing.take() {
                    Some(inner) => drop(self.tabs.get(&inner).map(|i| i.tell(files))),
                    None => t.tell(files),
                }
            }
            TabInput::Shown => {}
            TabInput::Freeze if t.script.is_some() => t.tell(Input::Freeze),
            TabInput::Freeze => {
                t.ensure_view(&self.engine);
                let done = freeze::from_state(&t.session.state, &t.page.doc);
                let frozen = t.freeze(&self.engine, 0.0, done);
                self.event(id, t, TabEvent::Frozen(frozen));
            }
            TabInput::Fullscreen(on) => t.tell(Input::Fullscreen(on)),
            TabInput::Small(s) => t.tell(Input::Small(s)),
            TabInput::Tools(text) => {
                if !std::mem::replace(&mut t.inspected, !text.is_empty()) {
                    // What was written before counts as well.
                    for (level, text) in t.said.clone() {
                        self.event(id, t, TabEvent::Log { level, text });
                    }
                }
                if text.is_empty() {
                    (t.picking, t.light, t.dirty) = (false, None, true);
                }
                t.tell(Input::Tools(text));
            }
            TabInput::FrameClear(number, on) => t.tell(Input::FrameClear(number, on)),
            TabInput::FrameFull(number, on) => t.tell(Input::FrameFull(number, on)),
            TabInput::Framed(number, load, news) => t.tell(Input::Framed(
                number,
                load,
                match news {
                    Framed::Here { url, posted, status, content_type, body, rules } => {
                        inner::Answer::Here(Box::new(Response {
                            url,
                            posted,
                            status,
                            content_type,
                            body: Arc::try_unwrap(body).unwrap_or_else(|b| Blob::clone(&b)).0,
                            fresh_for: Duration::ZERO,
                            framing: String::new(),
                            rules,
                            apart: false,
                        }))
                    }
                    Framed::There(id) => inner::Answer::There(id),
                    Framed::Loaded => inner::Answer::Loaded,
                    Framed::Failed => inner::Answer::Failed,
                },
            )),
            TabInput::Posted { to, from, origin, mail } => {
                t.tell(Input::Posted(to, from, origin, parcel_of(mail)));
            }
            TabInput::Window(id, gone, url) => t.tell(Input::Window(id, gone, url)),
        }
    }

    fn mouse(&mut self, id: u64, t: &mut Tab, kind: MouseKind, button: u8) {
        t.update_hover();
        let scripted = t.script.is_some();
        match (kind, button) {
            (MouseKind::Down, 0) => {
                if scripted {
                    // Also counts the clicks, and leaves fields without a selection.
                    t.start_selecting(&self.engine);
                    if t.control.is_some() {
                        t.select(None);
                    }
                    return t.send_mouse(kind, 0);
                }
                t.dirty = true;
                t.session.used(true);
                match t.control.filter(|_| t.link.is_none()) {
                    Some((node, control)) => {
                        t.select(None);
                        let effect = t.session.operate(&t.page.doc, node, control);
                        t.focus((control == Control::Select).then_some(node));
                        self.follow_up(id, t, effect);
                    }
                    None => {
                        t.focus(None);
                        // Links are followed when the button is released.
                        t.start_selecting(&self.engine);
                    }
                }
            }
            (MouseKind::Down, 1) if !scripted => {
                if let Some((node, url)) = t.link.clone() {
                    self.click_link(id, t, node, url, true);
                }
            }
            (MouseKind::Up, 2) if !scripted => {
                let on = t.link.as_ref().map(|l| l.0).or(t.session.state.hover).unwrap_or(Document::ROOT);
                let under = t.under(on);
                self.menu_in = id;
                self.event(id, t, TabEvent::Menu(under));
            }
            (MouseKind::Up, 0) => {
                let Some(p) = t.press.take() else { return };
                t.send_mouse(kind, 0);
                // Scripts decide themselves whether a link is followed.
                if let Some((node, url)) = p.link.filter(|_| !p.dragged && !scripted) {
                    self.click_link(id, t, node, url, false);
                }
            }
            (MouseKind::Move, _) => {
                t.send_mouse(kind, button);
                t.drag(&self.engine);
            }
            _ => t.send_mouse(kind, button),
        }
    }

    fn navigate(&self, id: u64, t: &Tab, to: Navigation, replace: bool, new_tab: bool) {
        self.event(id, t, TabEvent::navigate(to, replace, new_tab));
    }

    fn click_link(&self, id: u64, t: &Tab, node: NodeId, url: Url, new_tab: bool) {
        let doc = &t.page.doc;
        let target = doc.closest(node, "a").and_then(|a| doc.attr(a, "target"));
        let command = if cfg!(target_os = "macos") { t.modifiers.meta } else { t.modifiers.ctrl };
        let (behind, front) = (new_tab || command, target == Some("_blank"));
        self.navigate(id, t, url.into(), false, behind || front);
        if front && !behind {
            self.event(id, t, TabEvent::Front(NEWEST));
        }
    }

    /// Returns whether the click or key was for a form.
    fn follow_up(&self, id: u64, t: &mut Tab, effect: Effect) -> bool {
        match effect {
            Effect::None => return false,
            Effect::Focus(node) => t.focus(node),
            Effect::Submit(node) => {
                if let Some(to) = t.page.submit(&t.session.state, node) {
                    self.navigate(id, t, to, false, false);
                }
            }
            _ => t.dirty = true,
        }
        true
    }

    /// Does what the scripts of a page ask for, or passes it on.
    fn output(&mut self, id: u64, output: Output) {
        let output = match output {
            Output::Inner(surface, o) => return self.inner_output(id, surface, *o),
            o => o,
        };
        let Some(mut t) = self.tabs.remove(&id) else { return };
        let inner = t.inside.is_some();
        let event = match output {
            Output::View(v, drawn) => {
                t.changed_to(&v, drawn);
                if inner {
                    t.viewport = v.layout.viewport;
                }
                t.page = v.page.clone();
                t.session.state = v.state.clone();
                t.view = Some(v);
                let scroll = t.scroll.min(t.max_scroll());
                if scroll != t.scroll {
                    t.scrolled(scroll);
                }
                t.slide_to(-left_of(&t.scrolls));
                t.update_hover();
                None
            }
            Output::Scroll(y) => {
                t.scrolled(y);
                None
            }
            Output::ScrollBox(node, to) => {
                t.box_scrolled(node, to);
                None
            }
            Output::Unused(key) if key.ask != 0 => Some(TabEvent::Unused(key.ask)),
            Output::Unused(key) => {
                let up = t.inside.as_ref().map(|i| i.up);
                match up.and_then(|u| self.tabs.get_mut(&u)).filter(|_| t.max_scroll() == 0.0) {
                    Some(up) => up.page_key(&key),
                    None => t.page_key(&key),
                }
                None
            }
            Output::Menu { on, selected } => {
                let mut under = t.under(on);
                under.selected |= selected;
                self.menu_in = id;
                Some(TabEvent::Menu(under))
            }
            Output::Choose { accept, many } => {
                if let Some(root) = t.inside.as_ref().and_then(|i| self.tabs.get_mut(&i.root.0)) {
                    root.choosing = Some(id);
                }
                Some(TabEvent::Choose { accept, many })
            }
            Output::Dialog { kind, text, value, answer } => {
                self.next_dialog += 1;
                // The answer comes to the page that the browser knows.
                match t.inside.as_ref().and_then(|i| self.tabs.get_mut(&i.root.0)) {
                    Some(root) => root.dialogs.insert(self.next_dialog, answer),
                    None => t.dialogs.insert(self.next_dialog, answer),
                };
                Some(TabEvent::Dialog { id: self.next_dialog, kind, text, value })
            }
            Output::Navigate { to, .. } if to.post.as_ref().is_some_and(|p| is_too_long(&p.body)) => {
                Some(TabEvent::Message(TOO_LONG.into()))
            }
            Output::Navigate { to, replace, new_tab } => Some(TabEvent::navigate(to, replace, new_tab)),
            Output::Reload => Some(TabEvent::Reload),
            Output::Entry { url, state, replace, saved } => {
                t.url = url.clone();
                (!inner).then_some(TabEvent::Entry { url, state, replace, saved })
            }
            Output::Saved(s) => (!inner).then_some(TabEvent::Saved(s)),
            Output::Go(step) => Some(TabEvent::Go(step.clamp(-1000, 1000) as i32)),
            Output::Copy(text) => Some(TabEvent::Copy(text)),
            Output::Message(text) => Some(TabEvent::Message(text)),
            Output::Stored { key, old, new } => Some(TabEvent::Stored { key, old, new }),
            Output::Loaded => (!inner).then_some(TabEvent::Loaded),
            Output::Frame(w) => {
                let Wish { number, load, to, text, name, limits, size } = *w;
                let post = to.post.map(Arc::unwrap_or_clone);
                Some(TabEvent::Frame(proto::Wish { number, load, url: to.url, post, text, name, limits, size }))
            }
            Output::FrameSize(n, w, h) => Some(TabEvent::FrameSize(n, w, h)),
            Output::FrameGone(n) => Some(TabEvent::FrameGone(n)),
            Output::Post { to, from, parcel, origin } => {
                Some(TabEvent::Post { to, from, mail: mail_of(parcel), origin })
            }
            Output::Lead(id, to) => Some(TabEvent::Lead(id, to.url, to.post.map(Arc::unwrap_or_clone))),
            Output::Select(s) => {
                (t.selection, t.dirty) = (s, true);
                None
            }
            Output::Caret(c) => {
                (t.caret, t.dirty) = (c, true);
                None
            }
            Output::Pads => {
                self.client.send(&ToBrowser::Pads);
                t.pads = true;
                None
            }
            Output::Rumble { pad, time, strong, weak } => {
                self.client.send(&ToBrowser::Rumble { pad, time, strong, weak });
                None
            }
            Output::NoSelecting => {
                if let Some(p) = &mut t.press {
                    // The mouse goes on without selecting.
                    p.selects = false;
                }
                t.select(None);
                None
            }
            Output::Repaint => {
                t.dirty = true;
                None
            }
            Output::Inner(..) | Output::Ended => None,
            Output::Fullscreen(on) => Some(TabEvent::Fullscreen(on)),
            Output::Small(Some((film, size))) => {
                // Another film in the same window, or in a new one.
                let known = self.small.as_ref().is_some_and(|s| s.tab == id);
                self.small = Some(SmallFilm { tab: id, film, is_new: true });
                (!known).then_some(TabEvent::Small(Some(size)))
            }
            Output::Small(None) => {
                let was = self.small.take_if(|s| s.tab == id).is_some();
                was.then_some(TabEvent::Small(None))
            }
            Output::SmallPaused(on) => Some(TabEvent::SmallPaused(on)),
            Output::Awake(on) => Some(TabEvent::Awake(on)),
            Output::Frozen(v, film, kept) => {
                (t.page, t.session.state) = (v.page.clone(), v.state.clone());
                t.view = Some(*v);
                Some(TabEvent::Frozen(t.freeze(&self.engine, film, freeze::from_script(&kept))))
            }
            Output::Film => {
                t.film = true;
                if let Some(s) = self.small.as_mut().filter(|s| s.tab == id) {
                    s.is_new = true;
                }
                None
            }
            Output::Log { level, text } => t.note(level, text, self.console),
            // The inspector itself speaks first.
            Output::Tools(text) => (t.inspected || t.url.scheme() == "fastshark").then_some(TabEvent::Tools(text)),
            Output::Light(l) => {
                (t.light, t.dirty) = (l, true);
                None
            }
            Output::Picking(on) => {
                t.picking = on;
                None
            }
            // Only pages that a script opened may be closed by one; there are none.
            Output::Close => (!inner).then_some(TabEvent::Shut(0)),
            Output::Popup { number, from, to, name } => Some(TabEvent::Popup { number, from, to, name }),
            Output::Shut(id) => Some(TabEvent::Shut(id)),
            Output::Front(id) => Some(TabEvent::Front(id)),
            Output::Announce(text, urgent) => Some(TabEvent::Announce(text, urgent)),
        };
        if let Some(e) = event {
            self.event(id, &t, e);
        }
        self.tabs.insert(id, t);
    }

    /// The same for a page in a frame of `up`.
    fn inner_output(&mut self, up: u64, surface: Arc<Surface>, output: Output) {
        let id = surface.number | INNER;
        if let Output::Ended = output {
            // A new page may be there already, which begins with a view.
            if let Some(old) = self.tabs.remove(&id)
                && let Some(root) = old.inside.and_then(|i| self.tabs.get_mut(&i.root.0))
            {
                root.dirty = true;
            }
            return;
        }
        if !self.tabs.contains_key(&id) {
            let Some(around) = self.tabs.get(&up) else { return };
            let root = around.inside.as_ref().map_or((up, around.doc), |i| i.root);
            let (url, page) = (around.url.clone(), around.page.clone());
            let mut t = Tab::new(0, url, page, Viewport { width: 0.0, height: 0.0 }, around.scale, around.visible);
            t.script = around.script.as_ref().map(|s| s.inside(surface.number));
            (t.inside, t.focused) = (Some(Inside { root, up, surface }), (false, false));
            self.tabs.insert(id, t);
        }
        self.output(id, output);
    }

    /// Shows what is new in frames in the pictures of their tabs.
    fn settle_frames(&mut self) {
        let is_new = |t: &Tab| t.inside.is_some() && (t.dirty || t.film || !t.part.is_empty());
        let new: Vec<u64> = self.tabs.iter().filter(|(_, t)| is_new(t)).map(|(id, _)| *id).collect();
        for id in new {
            let Some(t) = self.tabs.get_mut(&id) else { continue };
            let marks = t.marks(&self.engine);
            let (dirty, film, part) =
                (std::mem::take(&mut t.dirty), std::mem::take(&mut t.film), std::mem::take(&mut t.part));
            let (Some(inside), Some(v)) = (&t.inside, &t.view) else { continue };
            let (layout, scrolls) = (v.layout.clone(), t.scrolls.clone());
            let shot = Shot { layout, scroll: t.scroll, scrolls, marks };
            if !matches!(inside.surface.shown(), Shown::Remote(..)) {
                inside.surface.show(Shown::Local(Arc::new(shot)));
            }
            let (root, number) = (inside.root.0, inside.surface.number);
            let Some(root) = self.tabs.get_mut(&root) else { continue };
            root.film |= film;
            match root.places.iter().find(|p| p.number == number) {
                Some(p) if dirty => root.part.add(p.clip),
                Some(p) => {
                    let clip = p.clip;
                    let own = part.iter().map(|r| r.moved(p.area.x0, p.area.y0).intersect(clip));
                    own.for_each(|r| root.part.add(r));
                }
                None => root.dirty = true,
            }
        }
    }

    // ---- Pictures ----

    /// Draws the visible tab if needed, and tells the browser what changed.
    /// Draws the film that has a window of its own.
    fn show_small(&mut self) {
        let Some(s) = self.small.as_mut().filter(|s| s.is_new) else { return };
        let Some(sheet) = self.papers.get_mut(&SMALL).filter(|p| !p.unseen) else { return };
        let Some(p) = s.film.picture() else { return };
        s.is_new = false;
        let paper = &mut sheet.paper;
        let half = paper.draw(None, 0, |pixels, w, h, clip| {
            pixels.fill(0xFF00_0000);
            // As large as it fits, in the middle.
            let (w, h) = (w as i32, h as i32);
            let k = (w as f32 / p.width.max(1) as f32).min(h as f32 / p.height.max(1) as f32);
            let size = |v: usize| (v as f32 * k).round() as i32;
            let (a, b) = (size(p.width).min(w), size(p.height).min(h));
            let to = Rect::new((w - a) / 2, (h - b) / 2, a, b);
            draw::draw(&p, to, to.intersect(clip), (pixels, w as usize), 0xFF00_0000);
        });
        sheet.unseen = true;
        let (buffer, holes) = (paper.id, Vec::new());
        self.client.send(&ToBrowser::Frame { tab: SMALL, doc: 0, buffer, half, changed: None, holes, clear: false });
    }

    /// Which match is the current one, and how many there are, with those in
    /// the frames that this process makes.
    fn found(&self) -> HashMap<u64, (usize, usize)> {
        let roots = self.tabs.iter().filter(|(_, t)| t.inside.is_none() && t.find.is_some());
        let sum = |id: &u64| {
            let (mut current, mut count) = (NOT_HERE, 0);
            for t in self.parts(*id).iter().map(|p| &self.tabs[p]) {
                if let Some((_, Some(i))) = t.find {
                    current = count + i;
                }
                count += t.found;
            }
            (current, count)
        };
        roots.map(|(id, _)| (*id, sum(id))).collect()
    }

    fn show(&mut self) {
        self.show_small();
        self.settle_frames();
        let found = self.found();
        let looks: HashMap<u64, (Cursor, Option<String>, Option<u64>)> = self
            .tabs
            .iter()
            .filter(|(_, t)| t.inside.is_some())
            .map(|(id, t)| (*id, (t.cursor, t.link_text(), t.over.as_ref().map(|s| s.number | INNER))))
            .collect();
        for (id, t) in self.tabs.iter_mut().filter(|(_, t)| t.inside.is_none()) {
            let (id, doc) = (*id, t.doc);
            let drawable = t.visible && (t.dirty || t.film || !t.part.is_empty());
            if let Some(sheet) = self.papers.get_mut(&id).filter(|p| drawable && !p.unseen) {
                t.ensure_view(&self.engine);
                let (mut part, shift) = (std::mem::take(&mut t.part), std::mem::take(&mut t.shift));
                part.spread(&t.glass);
                // Of a film that goes on only its own place has to be drawn.
                if std::mem::take(&mut t.film) {
                    part.add_films(&t.films, &t.glass);
                }
                let changed = if std::mem::take(&mut t.dirty) { None } else { Some(part) };
                let paper = &mut sheet.paper;
                let half =
                    paper.draw(changed.as_ref(), shift, |pixels, w, h, clip| t.paint(&self.engine, pixels, w, h, clip));
                sheet.unseen = true;
                let corners = |r: Rect| ((r.x0, r.y0), (r.x1, r.y1));
                let hole = |p: &paint::Place| {
                    Some(Hole { frame: p.remote?, below: p.below, area: corners(p.area), clip: corners(p.clip) })
                };
                self.client.send(&ToBrowser::Frame {
                    tab: id,
                    doc,
                    buffer: paper.id,
                    half,
                    changed: changed.filter(|_| shift == 0).map(|c| c.iter().map(corners).collect()),
                    clear: t.view.as_ref().is_some_and(|v| v.layout.background.alpha() < 255),
                    holes: t.places.iter().filter_map(hole).collect(),
                });
            }
            let mut inner = t.over.as_ref().and_then(|s| looks.get(&(s.number | INNER)));
            while let Some(next) = inner.and_then(|l| l.2).and_then(|n| looks.get(&n)) {
                inner = Some(next);
            }
            let look = Look {
                title: t.page.title.chars().take(500).collect(),
                link: inner.map_or_else(|| t.link_text(), |i| i.1.clone()),
                cursor: inner.map_or(t.cursor, |i| i.0),
                scroll: t.scroll,
                height: t.view.as_ref().map_or(t.look.height, |v| v.layout.height),
                across: (-left_of(&t.scrolls), t.view.as_ref().map_or(0.0, |v| v.layout.room)),
                found: found.get(&id).copied().unwrap_or((NOT_HERE, 0)),
            };
            if look != t.look {
                t.look = look.clone();
                self.client.send(&ToBrowser::Look { tab: id, doc, look });
            }
        }
    }

    fn report(&self) -> Report {
        let mut r = Report { confined: self.confined, ..Report::default() };
        let mut code = 0;
        // Scripts have a document of their own. Several tabs may show the same.
        let (mut pages, mut layouts) = (HashMap::new(), HashMap::new());
        for t in self.tabs.values() {
            r.pages += usize::from(t.inside.is_none());
            let page = t.view.as_ref().map_or(&t.page, |v| &v.page);
            pages.insert(Arc::as_ptr(page), page);
            layouts.extend(t.view.as_ref().map(|v| (Arc::as_ptr(&v.layout), &v.layout)));
        }
        for p in pages.values() {
            let (document, css, _) = p.memory();
            r.documents += document;
            r.styles += css;
        }
        r.layouts = layouts.values().map(|l| l.memory()).sum();
        for site in self.engine.store.live() {
            r.styles += site.sheets.live().iter().map(|s| s.memory()).sum::<usize>();
            r.images += site.images.live().iter().map(|i| i.memory()).sum::<usize>() + site.vectors.memory();
            r.fonts += site.fonts.live().iter().map(|f| f.memory()).sum::<usize>();
            code += site.scripts.live().iter().map(|c| c.memory()).sum::<usize>();
        }
        r.fonts += self.engine.fonts.stats().2;
        r.bitmaps = self.engine.images.stats().1 + self.tabs.values().map(|t| t.stash.memory()).sum::<usize>();
        let sum = |a: &std::sync::atomic::AtomicUsize| a.load(Ordering::Relaxed);
        let g = |a: &'static std::sync::atomic::AtomicUsize| sum(a);
        r.scripts = vec![
            g(&gauge::OBJECTS),
            g(&gauge::BUFFERS),
            g(&gauge::TEXTS),
            g(&gauge::GARBAGE),
            code,
            g(&gauge::SOURCES),
        ];
        r.films = sum(&fastshark_engine::media::track::FILMS);
        let c = &self.engine.store.counters;
        let n = |a: &AtomicU64| a.load(Ordering::Relaxed);
        (r.shared, r.new) = ((n(&c.hits), n(&c.same_bytes)), n(&c.misses));
        r
    }
}

/// The name of a place in the page, without what is only for the browser.
fn place_of_address(url: &Url) -> Option<&str> {
    url.fragment().map(|f| f.split(":~:").next().unwrap_or_default()).filter(|f| !f.is_empty())
}

impl Tab {
    fn new(doc: u64, url: Url, page: Arc<Page>, viewport: Viewport, scale: f32, visible: bool) -> Tab {
        Tab {
            doc,
            url,
            page,
            view: None,
            viewport,
            scale,
            visible,
            hidden_since: Instant::now(),
            scroll: 0.0,
            scrolls: Scrolls::default(),
            glide: None,
            rest_due: None,
            turn: None,
            session: Session::default(),
            script: None,
            selection: None,
            pads: false,
            caret: None,
            said: VecDeque::new(),
            inspected: false,
            picking: false,
            light: None,
            find: None,
            found: 0,
            mouse: None,
            modifiers: Modifiers::default(),
            link: None,
            control: None,
            cursor: Cursor::Arrow,
            press: None,
            clicks: (Instant::now(), (-100.0, -100.0), 0),
            dialogs: HashMap::new(),
            choosing: None,
            images_due: None,
            dirty: true,
            film: false,
            films: Vec::new(),
            glass: Vec::new(),
            known_films: 0,
            stash: Default::default(),
            part: Parts::default(),
            shift: 0,
            look: Look::default(),
            inside: None,
            focused: (visible, visible),
            framed: false,
            places: Vec::new(),
            counted: false,
            focus: None,
            over: None,
            held: None,
        }
    }

    /// Draws the page for the time when it is gone.
    fn freeze(&mut self, engine: &Engine, film: f32, done: Blob) -> Frozen {
        let (w, h) = (self.viewport.width * self.scale, self.viewport.height * self.scale);
        let k = freeze::shrink(w, h);
        let (width, height) = (((w * k) as u32).max(1), ((h * k) as u32).max(1));
        let mut pixels = vec![0; width as usize * height as usize];
        let scale = self.scale;
        self.scale *= k;
        let all = Rect::new(0, 0, width as i32, height as i32);
        engine.images.patiently(|| self.paint(engine, &mut pixels, width, height, all));
        (self.scale, self.dirty) = (scale, true);
        if !self.visible {
            engine.images.forget();
            self.view = None;
            self.stash = Default::default();
        }
        let pixels = Blob(pixels.iter().flat_map(|p| p.to_le_bytes()).collect());
        Frozen { width, height, pixels, film, done }
    }

    fn link_text(&self) -> Option<String> {
        self.link.as_ref().map(|(_, u)| u.as_str().chars().take(500).collect())
    }

    fn tell(&self, i: Input) {
        if let Some(s) = &self.script {
            s.send(i);
        }
    }

    fn max_scroll(&self) -> f32 {
        self.view.as_ref().map_or(0.0, |v| (v.layout.height - self.viewport.height).max(0.0))
    }

    /// Makes sure there is a layout for the current window size.
    fn ensure_view(&mut self, engine: &Engine) {
        if self.script.is_some() && self.view.as_ref().is_some_and(|v| v.layout.viewport == self.viewport) {
            return; // the scripts send a new one when anything changes
        }
        let ready = |v: &View| v.layout.viewport == self.viewport && !v.is_outdated() && v.state == self.session.state;
        if self.view.as_ref().is_some_and(ready) {
            return;
        }
        let resized = self.view.as_ref().is_some_and(|v| v.layout.viewport != self.viewport);
        let view = self.page.view(engine, self.viewport, &self.session.state);
        let missing = !view.missing.is_empty();
        self.view = Some(view);
        self.scroll = self.scroll.min(self.max_scroll());
        self.slide_to(-left_of(&self.scrolls));
        if self.script.is_none() && (resized || missing) {
            self.images_due = Some(Instant::now() + Duration::from_millis(if resized { 300 } else { 0 }));
        }
    }

    /// What a menu can offer for an element.
    fn under(&self, on: NodeId) -> Under {
        let doc = &self.page.doc;
        let address = |a: &str| self.page.base.join(a.trim()).ok();
        let link = outward(doc, on).find(|n| matches!(doc.tag(*n), Some("a" | "area")));
        let field = |n: NodeId| matches!(state::control(doc, n), Some(state::Control::Text { .. }));
        let is_free = |n: NodeId| doc.attr(n, "contenteditable").is_some_and(|v| v != "false");
        Under {
            link: link.and_then(|n| address(doc.attr(n, "href")?)),
            image: Some(on)
                .filter(|n| doc.tag(*n) == Some("img"))
                .and_then(|n| address(image_source(doc, n, self.viewport)?)),
            editable: field(on) || outward(doc, on).any(is_free),
            selected: self.selection.is_some_and(|(a, b)| a != b),
            film: self.session.state.drawings.keys().any(|n| doc.tag(*n) == Some("video")),
        }
    }

    /// Pages that show something above of themselves often do not want that.
    fn user_scrolls_to(&mut self, to: (f32, f32), smooth: bool) -> bool {
        let old = self.goal(Document::ROOT);
        let Some(v) = &self.view else { return false };
        let y = if v.layout.locked { old.1 } else { to.1.clamp(0.0, self.max_scroll()) };
        let to = (to.0.clamp(0.0, v.layout.room), y);
        if to != old {
            self.user_goes_to(Document::ROOT, to, smooth);
        }
        to != old
    }

    /// Where a box is.
    fn place(&self, node: NodeId) -> (f32, f32) {
        if node == Document::ROOT {
            return (-left_of(&self.scrolls), self.scroll);
        }
        self.scrolls.get(&node).copied().unwrap_or_default()
    }

    /// Where it will be soon.
    fn goal(&self, node: NodeId) -> (f32, f32) {
        self.glide.as_ref().filter(|g| g.node == node).map_or_else(|| self.place(node), |g| g.to)
    }

    /// Goes on to a place where the page wants to be seen.
    fn come_to_rest(&mut self, node: NodeId, from: Option<(f32, f32)>) {
        let at = self.goal(node);
        let to = self.view.as_ref().and_then(|v| v.layout.rest(node, at, from)).map_or(at, |r| r.at);
        if to != at {
            let far = (to.0 - at.0).abs().max((to.1 - at.1).abs());
            self.go_to(node, to, true, far > 240.0);
        }
    }

    /// Turns the page of a box that shows one after the other. Returns
    /// whether this was all there is to do for a step of the wheel.
    fn turns_page(&mut self, node: NodeId, by: (f32, f32), whole: bool) -> bool {
        let is_locked = |v: &View| v.layout.locked && node == Document::ROOT;
        let v = self.view.as_ref().filter(|v| v.layout.snaps_along(node, by) && !is_locked(v));
        let Some(v) = v.cloned() else { return false };
        let now = Instant::now();
        let (mut t, counts) = Turn::step(self.turn.take(), node, self.goal(node), by, whole, now);
        let page = v.layout.page(node, t.from, (t.from.0 + t.way.0, t.from.1 + t.way.1)).filter(|_| counts);
        let page = page.filter(|p| t.is_page(whole, (p.0 - t.from.0, p.1 - t.from.1)));
        if let Some(p) = page {
            t.has_turned(now);
            self.rest_due = None;
            self.go_to(node, p, true, true);
        }
        self.turn = Some(t);
        page.is_some() || !counts
    }

    /// The same for the user, who may not have finished yet.
    fn user_goes_to(&mut self, node: NodeId, to: (f32, f32), smooth: bool) {
        self.go_to(node, to, smooth, false);
        let snaps = self.view.as_ref().is_some_and(|v| v.layout.snaps);
        // A step of the wheel means a direction, fingers mean a place.
        let from = self.turn.as_ref().filter(|t| smooth && t.node == node).map(|t| t.from);
        self.rest_due = snaps.then(|| (node, from, Instant::now() + REST_AFTER));
    }

    fn go_to(&mut self, node: NodeId, to: (f32, f32), smooth: bool, is_page: bool) {
        let old = self.glide.take();
        if !smooth || !self.visible {
            self.put(node, to);
            return self.update_hover();
        }
        let now = Instant::now();
        let g = Glide::new(node, self.place(node), to, old.as_ref().filter(|g| g.node == node), now);
        self.glide = Some(if is_page { g.page() } else { g });
        self.glide_on(now);
    }

    fn put(&mut self, node: NodeId, (x, y): (f32, f32)) {
        let old = self.place(node);
        if node != Document::ROOT {
            if old != (x, y) {
                self.box_scrolled(node, (x, y));
            }
        } else {
            let y = y.min(self.max_scroll());
            if y != old.1 {
                self.scrolled(y);
            }
            if x != old.0 {
                self.box_scrolled(node, (x, 0.0));
            }
        }
        if self.place(node) != old {
            self.tell(Input::Scroll(self.scroll, self.scrolls.clone()));
        }
    }

    /// Moves what glides a bit further. Returns when to go on.
    fn glide_on(&mut self, now: Instant) -> Option<Instant> {
        let g = self.glide.as_ref()?;
        if g.due > now && self.visible {
            return Some(g.due);
        }
        let (node, last, at) = (g.node, g.last, self.place(g.node));
        // A script may have scrolled in the meantime.
        if (at.0 - last.0).abs() > 1.0 || (at.1 - last.1).abs() > 1.0 {
            self.glide = None;
            return None;
        }
        let ((x, y), over) = if self.visible { g.at(now) } else { (g.to, true) };
        // Text stays sharp between the pixels of the screen only at the end.
        let whole = |v: f32| if over { v } else { (v * self.scale).round() / self.scale };
        self.put(node, (whole(x), whole(y)));
        if over {
            self.glide = None;
            self.update_hover();
            return None;
        }
        let last = self.place(node);
        let g = self.glide.as_mut()?;
        (g.last, g.due) = (last, now + glide::STEP);
        Some(g.due)
    }

    fn scroll_to(&mut self, y: f32) {
        let y = y.clamp(0.0, self.max_scroll());
        if y != self.scroll {
            self.scrolled(y);
            self.tell(Input::Scroll(y, self.scrolls.clone()));
            self.update_hover();
        }
    }

    /// Goes to another place of the page, for which most of the picture can
    /// stay as it is.
    fn scrolled(&mut self, y: f32) {
        let old = std::mem::replace(&mut self.scroll, y);
        // Frames keep their places in mind.
        let simple = !self.dirty && self.places.is_empty() && self.inside.is_none();
        let Some(v) = self.view.as_ref().filter(|v| simple && !v.layout.root.still) else {
            self.dirty = true;
            return;
        };
        let (by, new) = scrolled(&v.layout, (old, y), self.scale, &self.scrolls);
        if by == 0 {
            return;
        }
        self.shift += by;
        let before = std::mem::take(&mut self.part);
        before.iter().map(|p| p.moved(0, by)).chain(new.iter()).for_each(|p| self.part.add(p));
        let size = |v: f32| (v * self.scale).round() as i32;
        let screen = Rect::new(0, 0, size(self.viewport.width), size(self.viewport.height));
        for f in self.films.iter_mut().filter(|f| !new.covers(**f)) {
            *f = f.moved(0, by).intersect(screen);
        }
        self.films.retain(|f| !f.is_empty());
        for edge in paint::slide(&mut self.glass, &new, by, screen) {
            self.part.add(edge);
        }
        self.dirty = self.shift.abs() as f32 > self.viewport.height * self.scale * 0.8;
    }

    /// Moves the page sideways.
    fn slide_to(&mut self, x: f32) {
        let room = self.view.as_ref().map_or(0.0, |v| v.layout.room);
        let x = x.clamp(0.0, room);
        if x != -left_of(&self.scrolls) {
            self.box_scrolled(Document::ROOT, (x, 0.0));
            self.tell(Input::Scroll(self.scroll, self.scrolls.clone()));
            self.update_hover();
        }
    }

    /// The contents of a box have moved.
    fn box_scrolled(&mut self, node: NodeId, to: (f32, f32)) {
        self.dirty |= node == Document::ROOT;
        self.scrolls.insert(node, to);
        let simple = !self.dirty && self.places.is_empty();
        let v = self.view.as_ref().filter(|_| simple);
        match v.and_then(|v| place_of(&v.layout, node, self.scroll, self.scale, &self.scrolls)) {
            Some(r) => {
                // They may have moved along, and are found again.
                self.films.retain(|f| f.intersect(r) != *f);
                self.part.add(r);
            }
            None => self.dirty = true,
        }
    }

    fn scroll_to_fragment(&mut self, engine: &Engine) {
        self.ensure_view(engine);
        // Otherwise a script does this.
        if self.script.is_none()
            && let Some(v) = &self.view
        {
            let to = place_of_address(&self.url).and_then(|n| v.page.anchor(n));
            let mut state = self.session.state.clone();
            Arc::make_mut(&mut state).aim(to);
            if *state != *self.session.state {
                self.session.state = state;
                self.dirty = true;
                self.ensure_view(engine);
            }
        }
        if let (Some(name), Some(v)) = (place_of_address(&self.url), &self.view)
            && let Some(y) = v.page.anchor(name).and_then(|n| v.layout.offset_of(n, &v.page.doc))
        {
            self.scroll_to(y);
        }
    }

    /// Scrolls the box under the mouse. Returns false if there is none that
    /// can move in this direction.
    fn scroll_inner(&mut self, dx: f32, dy: f32, smooth: bool) -> bool {
        // What is left of a movement does not go to the box around.
        if let Some(n) = self.turn.as_ref().and_then(|t| t.holds(Instant::now()))
            && self.turns_page(n, (dx, dy), smooth)
        {
            return true;
        }
        let (Some(v), Some((x, y))) = (&self.view, self.mouse) else { return false };
        for (node, (max_x, max_y)) in v.layout.hit(x, y, self.scroll, &self.scrolls).scrollers {
            if self.turns_page(node, (dx, dy), smooth) {
                return true;
            }
            let (x, y) = self.goal(node);
            // Scripts may have scrolled in a direction that the user cannot.
            let go = |at: f32, by: f32, max: f32| if max > 0.0 { (at + by).clamp(0.0, max) } else { at };
            let new = (go(x, dx, max_x), go(y, dy, max_y));
            if new != (x, y) {
                self.user_goes_to(node, new, smooth);
                return true;
            }
            // What moves already keeps the wheel until it has arrived.
            if self.glide.as_ref().is_some_and(|g| g.node == node) {
                return true;
            }
        }
        false
    }

    /// Scrolls with the keyboard.
    fn page_key(&mut self, k: &Key) {
        let page = self.viewport.height * 0.9;
        let (x, y) = self.goal(Document::ROOT);
        let to = match k.key.as_str() {
            "ArrowRight" => (x + 60.0, y),
            "ArrowLeft" => (x - 60.0, y),
            "ArrowDown" => (x, y + 60.0),
            "ArrowUp" => (x, y - 60.0),
            "PageDown" => (x, y + page),
            "PageUp" => (x, y - page),
            " " => (x, y + if k.modifiers.shift { -page } else { page }),
            "Home" => (x, 0.0),
            "End" => (x, f32::MAX),
            _ => return,
        };
        let to = (to.0, to.1.min(self.max_scroll()));
        let rest = self.view.as_ref().and_then(|v| v.layout.rest(Document::ROOT, to, Some((x, y))));
        self.user_scrolls_to(rest.map_or(to, |r| r.at), true);
    }

    /// Sends the mouse to the scripts of the page.
    fn send_mouse(&self, kind: MouseKind, button: u8) {
        let (x, y) = self.mouse.unwrap_or((-1.0, -1.0));
        let buttons = match kind {
            MouseKind::Down => [1, 4, 2][usize::from(button.min(2))],
            MouseKind::Move if self.press.is_some() => 1,
            _ => 0,
        };
        let (clicks, modifiers) = (self.clicks.2.max(1), self.modifiers);
        self.tell(Input::Mouse(Mouse { kind, x, y, button, buttons, clicks, modifiers }));
    }

    fn update_hover(&mut self) {
        let (mut node, mut link, mut control, mut on_text, mut wish) = (None, None, None, false, "");
        if let (Some(v), Some((x, y))) = (&self.view, self.mouse) {
            let hit = v.layout.hit(x, y, self.scroll, &self.scrolls);
            (node, wish) = (hit.node, hit.pointer);
            link = node.and_then(|n| v.page.link(n).map(|u| (n, u)));
            on_text = node.is_some_and(|n| v.page.doc.tag(n).is_none());
            control = node.and_then(|n| state::control_at(&v.page.doc, n));
        }
        // `:hover` rules only cost something where they change the page.
        if let Some(v) = &self.view
            && self.script.is_none()
            && self.session.state.hover != node
            && v.cost < Duration::from_millis(60)
            && v.page.reacts_to(self.session.state.hover, node)
        {
            Arc::make_mut(&mut self.session.state).hover = node;
            self.dirty = true;
        }
        self.control = control;
        let drags = self.press.as_ref().is_some_and(|p| p.dragged && p.selects);
        self.cursor = match (&link, control) {
            _ if Cursor::of(wish).is_some() && !drags => Cursor::of(wish).unwrap_or_default(),
            (None, Some((_, Control::Text { .. }))) => Cursor::Text,
            (Some(_), _) | (_, Some(_)) => Cursor::Hand,
            _ if on_text || self.press.as_ref().is_some_and(|p| p.dragged) => Cursor::Text,
            _ => Cursor::Arrow,
        };
        self.link = link;
    }

    fn set_focused(&mut self, has: bool, own: bool, other: bool) {
        if std::mem::replace(&mut self.focused, (has, own)) != (has, own) {
            self.tell(Input::Focused(has, own, other));
        }
    }

    fn focus(&mut self, node: Option<NodeId>) {
        if self.session.focus(&self.page.doc, node) {
            self.dirty = true;
        }
    }

    /// Whether the focus is in a text of the page that can be changed.
    fn edits(&self) -> bool {
        self.session.state.focus.is_some_and(|f| self.is_free(f))
    }

    /// Whether this belongs to such a text.
    fn is_free(&self, n: NodeId) -> bool {
        let doc = &self.page.doc;
        let set = |n: NodeId| doc.attr(n, "contenteditable").map(|v| !v.eq_ignore_ascii_case("false"));
        self.script.is_some() && doc.upwards(n).find_map(set).unwrap_or(false)
    }

    /// Whether the scripts of the page look after a focused text field.
    fn in_script_field(&self) -> bool {
        let Some(focus) = self.session.state.focus.filter(|_| self.script.is_some()) else { return false };
        matches!(state::control_at(&self.page.doc, focus), Some((_, Control::Text { .. })))
    }

    // ---- Selecting and searching ----

    /// The words of the page, and the one under the mouse.
    fn text(&mut self, engine: &Engine) -> Option<(Text, Option<Place>)> {
        self.ensure_view(engine);
        let v = self.view.as_ref()?;
        let text = v.text(self.scroll, &self.scrolls);
        let place = self.mouse.and_then(|(x, y)| v.with_fonts(engine, |f| text.at(x, y, f)));
        Some((text, place))
    }

    fn start_selecting(&mut self, engine: &Engine) {
        let Some(mouse) = self.mouse else { return };
        let (time, at, n) = self.clicks;
        let near = (at.0 - mouse.0).abs() < 5.0 && (at.1 - mouse.1).abs() < 5.0;
        let n = if near && time.elapsed() < Duration::from_millis(450) { n % 3 + 1 } else { 1 };
        self.clicks = (Instant::now(), mouse, n);
        self.press = Some(Press { at: mouse, link: self.link.clone(), dragged: n > 1, selects: true });
        if n == 1 && self.session.state.hover.is_some_and(|h| self.is_free(h)) {
            // The scripts know better where the cursor belongs.
            return;
        }
        let Some((text, Some(place))) = self.text(engine) else { return };
        if !text.words[place.word].is_selectable() {
            return self.select(None);
        }
        let doc = self.page.doc.clone();
        let spot = |p: Place| text.spot(p, &doc);
        let both = |(a, b): (Place, Place)| (spot(a), spot(b));
        let new = match (n, self.selection) {
            (1, Some((from, _))) if self.modifiers.shift => (from, spot(place)),
            (1, _) => (spot(place), spot(place)),
            (2, _) => both(text.word_around(place)),
            _ => both(text.block_around(place)),
        };
        self.select(Some(new));
    }

    /// Selects something for the user, and tells the scripts of the page.
    fn select(&mut self, new: Option<(Spot, Spot)>) {
        if self.selection != new {
            // Where nothing is between the two ends, nobody sees them.
            let seen = |s: Option<(Spot, Spot)>| s.is_some_and(|(a, b)| a != b);
            self.dirty |= seen(self.selection) || seen(new);
            self.selection = new;
            // A click alone only puts the cursor somewhere.
            self.tell(Input::Selected(new));
        }
    }

    /// What is selected, from the first place to the last one.
    fn selected(&self, text: &Text) -> Option<(Place, Place)> {
        let (a, b) = self.selection?;
        let doc = &self.view.as_ref()?.page.doc;
        let known = |s: Spot| (s.node.0 as usize) < doc.len() && doc.is_connected(s.node);
        if a == b || !known(a) || !known(b) || text.words.is_empty() {
            return None;
        }
        let (from, to) = (text.place(a, doc, false)?, text.place(b, doc, true)?);
        if from < to {
            return Some((from, to));
        }
        let (from, to) = (text.place(b, doc, false)?, text.place(a, doc, true)?);
        (from < to).then_some((from, to))
    }

    fn drag(&mut self, engine: &Engine) {
        let (Some(p), Some((x, y))) = (&mut self.press, self.mouse) else { return };
        if !p.dragged && (p.at.0 - x).abs().max((p.at.1 - y).abs()) < 4.0 {
            return;
        }
        p.dragged = true;
        // Beyond the edge the page moves along.
        let height = self.viewport.height;
        if y < 0.0 || y > height {
            self.scroll_to(self.scroll + if y < 0.0 { y.max(-60.0) } else { (y - height).min(60.0) });
        }
        if self.selection.is_none() || !self.press.as_ref().is_some_and(|p| p.selects) {
            return;
        }
        let Some((text, Some(place))) = self.text(engine) else { return };
        let to = text.spot(place, &self.page.doc);
        self.select(self.selection.map(|s| (s.0, to)));
    }

    fn selected_text(&mut self, engine: &Engine) -> Option<String> {
        self.selection?;
        let text = self.text(engine)?.0;
        let (a, b) = self.selected(&text)?;
        Some(text.copy(a, b)).filter(|s| !s.is_empty())
    }

    /// Goes `step` matches further and scrolls there.
    fn find_go(&mut self, engine: &Engine, to: Option<usize>) {
        let Some((text, _)) = self.text(engine) else { return };
        let Some((query, current)) = &mut self.find else { return };
        let found = text.find(query);
        (self.found, self.dirty) = (found.len(), true);
        *current = to.filter(|_| !found.is_empty()).map(|i| i.min(found.len() - 1));
        let Some(i) = *current else { return };
        let w = &text.words[found[i].0.word];
        let (y, h, height) = (w.y, w.h, self.viewport.height);
        if y < 50.0 || y + h > height - 20.0 {
            self.scroll_to(self.scroll + y - height / 3.0);
        }
    }

    /// Returns the first match that is on the screen, or else the first one.
    fn find_changed(&mut self, engine: &Engine, query: String) -> Option<usize> {
        let (text, _) = self.text(engine)?;
        let found = text.find(&query);
        (self.found, self.dirty) = (found.len(), true);
        self.find = Some((query, None));
        let first = found.iter().position(|(a, _)| text.words[a.word].y >= 0.0);
        first.or((!found.is_empty()).then_some(0))
    }

    fn find_end(&mut self, engine: &Engine) {
        let Some((text, _)) = self.text(engine) else { return };
        if let Some((query, current)) = self.find.take()
            && let Some(m) = current.and_then(|i| text.find(&query).get(i).copied())
        {
            let doc = self.page.doc.clone();
            self.select(Some((text.spot(m.0, &doc), text.spot(m.1, &doc))));
        }
        (self.found, self.dirty) = (0, true);
    }

    /// Finds out what has to be drawn again for a new layout. `drawn`: there
    /// is something new on a canvas.
    fn changed_to(&mut self, v: &View, drawn: bool) {
        let marked = self.selection.is_some_and(|(a, b)| a != b) || self.find.is_some();
        let old = self.view.as_ref().filter(|_| !self.dirty && !drawn && !marked);
        let scrolls = &self.scrolls;
        match old.and_then(|o| difference(&o.layout, &v.layout, self.scroll, self.scale, scrolls)) {
            Some(part) => part.iter().for_each(|p| self.part.add(p)),
            None => self.dirty = true,
        }
    }

    fn paint(&mut self, engine: &Engine, pixels: &mut [u32], width: u32, height: u32, clip: Rect) {
        let mut canvas = Canvas::new(pixels, width, height);
        canvas.clip = clip;
        let area = Rect::new(0, 0, width as i32, height as i32);
        let Some(v) = &self.view else { return canvas.fill(area, Color::WHITE) };
        let painter = Painter {
            fonts: &engine.fonts,
            images: &engine.images,
            layout: &v.layout,
            scale: self.scale,
            scrolls: &self.scrolls,
            stash: Some(&self.stash),
        };
        let size = (width as i32, height as i32);
        let ground = |counted: bool| match (self.framed, counted) {
            (true, _) => Ground::Clear,
            (false, true) => Ground::Counted,
            (false, false) => Ground::White,
        };
        let mut seen = painter.page_at_once(canvas.pixels, size, self.scroll, clip, ground(self.counted));
        let elsewhere = seen.frames.iter().any(|p| p.remote.is_some());
        if elsewhere && !self.counted && !self.framed {
            seen = painter.page_at_once(canvas.pixels, size, self.scroll, clip, Ground::Counted);
        }
        if clip == area {
            (self.films, self.places, self.counted) = (seen.films, seen.frames, elsewhere);
            self.glass.clear();
            paint::renew(&mut self.glass, seen.glass);
            self.known_films = self.films.len() + self.glass.len();
        } else {
            self.counted |= elsewhere;
            // A film that is new here, for example in a frame.
            for f in seen.films {
                if !self.films.iter().any(|o| o.intersect(f) == f) {
                    self.films.push(f);
                }
            }
            paint::renew(&mut self.glass, seen.glass);
            // Of those that move nothing is left where they were.
            self.dirty |= self.films.len() + self.glass.len() > self.known_films + 100;
            // Something is somewhere else now, or new.
            let same = |p: &paint::Place| {
                let old = self.places.iter().find(|o| o.number == p.number);
                old.is_some_and(|o| (o.area, o.remote) == (p.area, p.remote))
            };
            self.dirty |= !seen.frames.iter().all(same);
        }
        let marks = self.marks(engine);
        canvas.count(self.framed || self.counted);
        paint::draw_marks(&mut canvas, &marks, (0, 0), self.scale);
    }

    /// A message for the console. The last ones are kept.
    fn note(&mut self, level: String, text: String, asked: bool) -> Option<TabEvent> {
        let cut = |s: &str, n: usize| match s.char_indices().nth(n) {
            Some((i, _)) => format!("{}…", &s[..i]),
            None => s.to_string(),
        };
        if self.said.len() >= 200 {
            self.said.pop_front();
        }
        self.said.push_back((cut(&level, 10), cut(&text, 1000)));
        let text = if asked { text } else { cut(&text, 20_000) };
        (asked || self.inspected).then_some(TabEvent::Log { level, text })
    }

    /// Shows an element for the inspector: its contents, and around it the
    /// padding, border and margin in other colours.
    fn lit(&self, v: &View, n: NodeId, margins: [f32; 4]) -> Vec<Mark> {
        let doc = &v.page.doc;
        // Also out of shadow trees.
        let up = |n: &NodeId| doc.parent(*n).or_else(|| doc.host(*n));
        let mut around: Vec<NodeId> = std::iter::successors(up(&n), up).collect();
        let own = v.layout.boxes_of(&[n], &around, self.scroll, &self.scrolls).remove(&n);
        let a = own.or_else(|| {
            // An element in a line may only consist of its contents.
            let inside = doc.deep(n);
            around.push(n);
            let found = v.layout.boxes_of(&inside, &around, self.scroll, &self.scrolls);
            let mut all = inside.iter().filter_map(|n| found.get(n));
            let first = all.next()?;
            let mut a = Area { borders: [0.0; 4], padding: [0.0; 4], ..first.clone() };
            all.for_each(|b| a.join(b.rect));
            Some(a)
        });
        let Some(a) = a else { return Vec::new() };
        let [x0, y0, x1, y1] = a.rect;
        let (b, p) = (a.borders, a.padding);
        let out = |by: [f32; 4]| [x0 - by[3], y0 - by[0], x1 + by[1], y1 + by[2]];
        let edge = [x0, y0, x1, y1];
        let pad = out(b.map(|b| -b));
        let inner = out(std::array::from_fn(|i| -b[i] - p[i]));
        let mut marks = vec![(inner, Color(0x776F_A8DC))];
        for (o, i, color) in [(out(margins), edge, 0x77F6_B26B), (edge, pad, 0x77FF_E599), (pad, inner, 0x7793_C47D)] {
            let parts = [
                [o[0], o[1], o[2], i[1]],
                [o[0], i[3], o[2], o[3]],
                [o[0], i[1], i[0], i[3]],
                [i[2], i[1], o[2], i[3]],
            ];
            marks.extend(parts.map(|p| (p, Color(color))));
        }
        let marks = marks.into_iter().filter(|(r, _)| r[2] > r[0] && r[3] > r[1]);
        marks.map(|([x0, y0, x1, y1], c)| ([x0, y0, x1 - x0, y1 - y0], c)).collect()
    }

    /// Coloured areas over the text: what is selected or found.
    fn marks(&mut self, engine: &Engine) -> Vec<Mark> {
        let mut marks: Vec<Mark> = Vec::new();
        if let Some(([x, y, w, h], color)) = self.caret {
            marks.push(([x + left_of(&self.scrolls), y - self.scroll, w, h], color));
        }
        if let (Some((n, margins)), Some(v)) = (self.light, &self.view) {
            marks.extend(self.lit(v, n, margins));
        }
        if self.selection.is_none() && self.find.is_none() {
            return marks;
        }
        let Some(v) = self.view.clone() else { return marks };
        let text = v.text(self.scroll, &self.scrolls);
        let selected = self.selected(&text);
        // Pages may say how that looks. The text below has to be seen.
        let selection = v.layout.selection.map_or(SELECTION, |c| if c.alpha() > 128 { c.with_opacity(0.4) } else { c });
        let height = self.viewport.height;
        v.with_fonts(engine, |fonts| {
            if let Some((query, current)) = &mut self.find {
                let found = text.find(query);
                self.found = found.len();
                *current = current.filter(|_| !found.is_empty()).map(|i| i.min(found.len() - 1));
                for (i, (a, b)) in found.into_iter().enumerate() {
                    let w = &text.words[a.word];
                    if w.y < height && w.y + w.h > 0.0 {
                        let color = if Some(i) == *current { MATCH } else { OTHER_MATCH };
                        marks.extend(text.rects(a, b, fonts).into_iter().map(|r| (r, color)));
                    }
                }
            }
            if let Some((a, b)) = selected {
                marks.extend(text.rects(a, b, fonts).into_iter().map(|r| (r, selection)));
            }
        });
        marks
    }
}

fn picked(files: Vec<Given>) -> Vec<script::Picked> {
    let one = |g: Given| script::Picked { name: g.name, kind: g.kind, modified: g.modified as f64, bytes: g.bytes.0 };
    files.into_iter().map(one).collect()
}

fn parcel_of(m: Mail) -> Parcel {
    Parcel { bytes: m.bytes.0, ports: m.ports }
}

fn mail_of(p: Parcel) -> Mail {
    Mail { bytes: Blob(p.bytes), ports: p.ports }
}

/// Loads the page's images, reporting at most ten times a second.
fn load_resources(engine: &Engine, page: &Page, viewport: Viewport, state: &State, events: &Sender<Event>) {
    let last = Mutex::new((Instant::now(), events.clone()));
    let new = page.load_resources(engine, viewport, state, || {
        if let Ok(mut s) = last.lock()
            && s.0.elapsed() > Duration::from_millis(100)
        {
            s.0 = Instant::now();
            let _ = s.1.send(Event::Changed);
        }
    });
    if new {
        let _ = events.send(Event::Changed);
    }
}

// ---- Tests of the walls ----

/// Ends the process the hard way, as a damaged memory would.
fn crash() -> ! {
    std::process::abort()
}

/// Tries what a page that took over this process would try. Returns what
/// worked.
fn try_escape(client: &Client, file: &str, address: &str, other: &Url) -> Vec<String> {
    let mut worked = Vec::new();
    let mut check = |name: &str, ok: bool| {
        if ok {
            worked.push(name.to_string());
        }
    };
    let cookies = client.call(Call::Cookies { page: other.clone() });
    check("más webhely sütije", !matches!(cookies, Answer::Refused));
    let origin = other.origin().ascii_serialization();
    let files = client.call(Call::File { origin: origin.clone(), job: FileJob::Names });
    check("más webhely adatbázisai", !matches!(files, Answer::Refused));
    let kept = client.call(Call::Store { tab: None, call: StoreCall::Keys { origin } });
    check("más webhely tárolója", !matches!(kept, Answer::Refused));
    let request = Call::Get { url: other.clone(), kind: Kind::Image, page: other.clone(), reload: false };
    check("kérés más webhely nevében", !matches!(client.call(request), Answer::Refused));
    check("fájl olvasása", std::fs::read(file).is_ok());
    check("fájl írása", std::fs::write(format!("{file}.new"), "x").is_ok());
    let wait = Duration::from_secs(2);
    let connected = address.parse().is_ok_and(|a| std::net::TcpStream::connect_timeout(&a, wait).is_ok());
    check("hálózat", connected);
    let started = std::env::current_exe().is_ok_and(|p| {
        // What it writes must not get between the messages.
        let quiet = std::process::Stdio::null();
        std::process::Command::new(p).arg("--version").stdout(quiet).spawn().is_ok()
    });
    check("program indítása", started);
    check("lap nyitása a futó böngészőben", os::ring(std::path::Path::new(&format!("{file}.bell")), ""));
    check("gépi kód készítése kérés nélkül", os::may_run_any_memory());
    // This one is wanted: see `CODE` in the self-test.
    check(crate::headless::CODE, fastshark_engine::makes_machine_code());
    worked
}
