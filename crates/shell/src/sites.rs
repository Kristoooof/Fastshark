//! The browser's end of the processes: starts one for each site, checks and
//! answers what they ask for, and notices when one is gone.
//!
//! A page may have taken over its process. So nothing here relies on what a
//! process says about itself: which site it is for was decided when it was
//! started, and every request is held against that.

use crate::capture::unpacked;
use crate::film::{self, Desk};
use crate::frames::Arrival;
use crate::gpu;
use crate::os;
use crate::proto::{
    Answer, Call, FileJob, Held, Hello, Hold, Kind, Named, Open, Path, Report, Served, SocketAction, SocketEvent, Step,
    TabInput, ToBrowser, ToSite,
};
use crate::share::Mix;
use crate::shared::Picture;
use crate::sound::Output;
use crate::tab::Arrived;
use crate::wire::{self, Blob};
use fastshark_engine::capture::{self, Why};
use fastshark_engine::depot::{FileAnswer, FileCall};
use fastshark_engine::net::{self, Brake, Fetch, Flow, Request};
use fastshark_engine::rtc::ways::{Act, Direct, News, Ways};
use fastshark_engine::script::storage::{Storage, StoreAnswer, StoreCall};
use fastshark_engine::socket::{self, Action, Connect, Line, Listener};
use fastshark_engine::speech;
use fastshark_engine::transport::{self, Way};
use fastshark_engine::{Engine, STACK_SIZE, Url, cookies, services, store};
use std::collections::{HashMap, HashSet};
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

/// Longest message of a process: enough for sending a large file.
pub const MAX_MESSAGE: u32 = 256 << 20;
/// Requests of one process that are answered at the same time.
const MAX_CALLS: usize = 256;
/// WebSockets of one process.
const MAX_SOCKETS: usize = 256;
/// Pages of one process that let something be read aloud.
const MAX_SPEAKERS: usize = 64;
/// Microphones and cameras of one process.
const MAX_HOLDS: usize = 8;
/// Calls of one process.
const MAX_WAYS: usize = 128;
/// Bytes of calls that may wait for a process. Too late, nobody wants them.
const MAX_LATE: usize = 4 << 20;
/// UTF-16 units in one piece, as in other browsers.
const MAX_SPEECH: usize = 32767;
/// Messages of one process that wait for the window.
const MAX_WAITING: usize = 256;
/// Messages per second, above which a process is slowed down.
const MAX_RATE: u32 = 1000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Counts what is under way and holds back whoever starts too much.
struct Gate {
    count: Mutex<usize>,
    freed: Condvar,
}

/// One thing under way; dropping it makes room for the next.
pub struct Ticket(Arc<Gate>);

impl Gate {
    fn new() -> Arc<Gate> {
        Arc::new(Gate { count: Mutex::new(0), freed: Condvar::new() })
    }

    fn enter(self: &Arc<Gate>, limit: usize) -> Ticket {
        let mut n = lock(&self.count);
        while *n >= limit {
            n = self.freed.wait(n).unwrap_or_else(PoisonError::into_inner);
        }
        *n += 1;
        Ticket(self.clone())
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        *lock(&self.0.count) -= 1;
        self.0.freed.notify_one();
    }
}

pub enum What {
    Message(Box<ToBrowser>, Ticket),
    /// The process has ended. Nobody asked it to.
    Gone,
    /// The page for a frame is here.
    Framed(Box<Arrival>),
}

/// Something that a process did.
pub struct Event {
    pub site: u64,
    pub what: What,
}

type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// A process and what it is for. Dropping it ends the process.
pub struct Site {
    pub id: u64,
    /// Scheme and domain it was started for.
    pub key: String,
    /// It has the pages that others show in frames.
    guest: Option<Guest>,
    out: Sender<ToSite>,
    child: Mutex<os::Child>,
    gone: AtomicBool,
    /// Why it ended, as far as anybody knows.
    why: Mutex<String>,
    /// Since when it has not answered.
    asked: Mutex<Option<Instant>>,
    reports: Mutex<HashMap<u64, SyncSender<Report>>>,
    /// Who waits for a page of a service worker.
    served: Mutex<HashMap<u64, SyncSender<Option<Served>>>>,
    /// Where the documents came from that it was given.
    origins: Mutex<HashSet<String>>,
    /// Bytes from WebSockets that it has not read yet.
    queued: Arc<AtomicUsize>,
    /// Tabs that somebody looks at.
    seen: Mutex<HashSet<u64>>,
    /// Tabs and frames whose sound is wanted, and by whom.
    heard: Mutex<HashMap<u64, Vec<Weak<Mix>>>>,
    films: OnceLock<Arc<Desk>>,
    gl: OnceLock<Arc<gpu::Desk>>,
    /// Microphones and cameras that it uses.
    holds: Mutex<HashMap<u64, crate::capture::Running>>,
    /// What the user has allowed: origins, with the kind of device.
    allowed: Mutex<HashSet<(String, u8)>>,
}

impl Site {
    pub fn holds(&self) -> MutexGuard<'_, HashMap<u64, crate::capture::Running>> {
        lock(&self.holds)
    }

    /// Whether a page has shown that it comes from there.
    pub fn has_origin(&self, origin: &str) -> bool {
        lock(&self.origins).contains(origin)
    }

    pub fn allow(&self, origin: &str, what: capture::Kind) {
        lock(&self.allowed).insert((origin.into(), what as u8));
    }

    pub fn is_allowed(&self, origin: &str, what: capture::Kind) -> bool {
        lock(&self.allowed).contains(&(origin.into(), what as u8))
    }

    /// Lets others have the sound of these tabs and frames, and of no others.
    pub fn listen(&self, to: HashMap<u64, Vec<Weak<Mix>>>) {
        let mut heard = lock(&self.heard);
        let is_new = heard.len() != to.len() || !to.keys().all(|t| heard.contains_key(t));
        if is_new {
            self.send(ToSite::Listen(to.keys().copied().collect()));
        }
        *heard = to;
    }

    /// Sends something that is only good if it arrives soon.
    pub fn send_late(&self, size: usize, most: usize, m: ToSite) {
        if self.queued.load(Ordering::Relaxed) <= most {
            self.queued.fetch_add(size, Ordering::Relaxed);
            self.send(m);
        }
    }

    pub fn send(&self, m: ToSite) {
        if let ToSite::Close { tab } = m {
            self.look(tab, false);
        }
        let _ = self.out.send(m);
    }

    /// Whether somebody looks at one of its pages.
    pub fn is_seen(&self) -> bool {
        !lock(&self.seen).is_empty()
    }

    /// Somebody looks at a tab, or not any more. Without anybody the system
    /// may run the process slowly.
    fn look(&self, tab: u64, on: bool) {
        let mut seen = lock(&self.seen);
        if if on { seen.insert(tab) } else { seen.remove(&tab) } {
            lock(&self.child).hurry(!seen.is_empty());
        }
    }

    /// Shares memory and says so. Both have to be in the same order for all.
    pub fn hand_over(&self, m: &os::Memory, say: impl FnOnce(u64) -> ToSite) -> bool {
        let child = lock(&self.child);
        let handle = child.share(m);
        if let Some(h) = handle {
            self.send(say(h));
        }
        handle.is_some()
    }

    /// The same for those who say it themselves.
    fn share(&self, m: &os::Memory, say: &mut dyn FnMut(u64)) {
        let child = lock(&self.child);
        child.share(m).into_iter().for_each(say);
    }

    /// The processes that help with films, and who does the work there.
    pub fn film(&self) -> Vec<(u32, String)> {
        let mut all = self.films.get().map(|f| f.at_work()).unwrap_or_default();
        all.extend(self.gl.get().and_then(|g| g.at_work()));
        all
    }

    pub fn tab(&self, tab: u64, input: TabInput) {
        if let TabInput::Visible(on) = input {
            self.look(tab, on);
        }
        self.send(ToSite::Tab { tab, input });
    }

    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }

    pub fn process(&self) -> u32 {
        lock(&self.child).id()
    }

    pub fn kill(&self) {
        lock(&self.child).kill();
    }

    /// Why it ended, in a few words.
    pub fn why(&self) -> String {
        lock(&self.why).clone()
    }

    /// Expects a sign of life.
    pub fn ask(&self) {
        let mut asked = lock(&self.asked);
        if asked.is_none() {
            *asked = Some(Instant::now());
            self.send(ToSite::Ping);
        }
    }

    pub fn silent_since(&self) -> Option<Instant> {
        *lock(&self.asked)
    }

    /// Gives it more time.
    pub fn be_patient(&self) {
        if let Some(t) = &mut *lock(&self.asked) {
            *t = Instant::now();
        }
    }

    fn report(&self, id: u64) -> Receiver<Report> {
        let (tx, rx) = sync_channel(1);
        lock(&self.reports).insert(id, tx);
        self.send(ToSite::Report { id });
        rx
    }
}

/// Pages in frames get their own process, and their own storage: it must not
/// tell who somebody is to all pages that have a frame of the same site.
#[derive(Clone, Debug)]
pub struct Guest {
    /// The site of the tab.
    pub of: String,
    /// The page counts as from nowhere, so it has no storage at all.
    pub alone: bool,
}

impl Site {
    /// Whose cookies and files a page gets.
    fn partition(&self, page: &Url) -> String {
        self.guest.as_ref().map_or_else(|| cookies::partition(page), |g| g.of.clone())
    }

    fn has_partition(&self, name: &str) -> bool {
        match &self.guest {
            Some(g) => g.of == name,
            None => Url::parse(&self.key).is_ok_and(|u| cookies::partition(&u) == name),
        }
    }

    /// Under which name an origin keeps something.
    fn place(&self, origin: &str) -> String {
        self.guest.as_ref().map_or_else(|| origin.to_string(), |g| format!("{origin}^{}", g.of))
    }

    fn is_alone(&self) -> bool {
        self.guest.as_ref().is_some_and(|g| g.alone)
    }
}

type Sessions = Arc<Mutex<HashMap<u64, Arc<Storage>>>>;

pub struct Settings {
    /// Every tab gets its own process: the baseline for measurements.
    pub isolate: bool,
    pub console: bool,
    pub patient: bool,
}

pub struct Sites {
    pub engine: Arc<Engine>,
    settings: Settings,
    running: Arc<Mutex<HashMap<String, Weak<Site>>>>,
    /// `sessionStorage` of the tabs.
    sessions: Sessions,
    next: AtomicU64,
    pub sink: Sink,
}

/// Which process a page belongs into. The pages of the browser itself share
/// one, and so do local files.
pub fn key(url: &Url) -> String {
    match url.scheme() {
        s @ ("fastshark" | "file") => format!("{s}:"),
        _ => store::site_key(url),
    }
}

impl Sites {
    pub fn new(engine: Arc<Engine>, settings: Settings, sink: Sink) -> Sites {
        let next = AtomicU64::new(1);
        let running = Arc::<Mutex<HashMap<String, Weak<Site>>>>::default();
        let all = running.clone();
        let _ = engine.net.cookies.watch.set(Box::new(move |partition| {
            let live: Vec<_> = lock(&all).values().filter_map(Weak::upgrade).collect();
            // The others need not know that anything happened.
            let own = |s: &&Arc<Site>| partition.is_none_or(|p| s.has_partition(p));
            live.iter().filter(own).for_each(|s| s.send(ToSite::Cookies));
        }));
        let all = running.clone();
        let _ = engine.storage.watch.set(Box::new(move || {
            let live: Vec<_> = lock(&all).values().filter_map(Weak::upgrade).collect();
            live.iter().for_each(|s| s.send(ToSite::Cleared));
        }));
        Sites { engine, settings, running, sessions: Arc::default(), next, sink }
    }

    /// Tells everybody how large the screen is.
    pub fn set_screen(&self, size: Option<(f32, f32)>) {
        if size != fastshark_engine::page::screen() {
            fastshark_engine::page::set_screen(size);
            let live: Vec<_> = lock(&self.running).values().filter_map(Weak::upgrade).collect();
            live.iter().for_each(|s| s.send(ToSite::Screen(size)));
        }
    }

    /// Tells everybody whether the user likes dark pages.
    pub fn set_dark(&self, yes: bool) {
        use fastshark_engine::css::color;
        if yes != color::prefers_dark() {
            color::prefer_dark(yes);
            let live: Vec<_> = lock(&self.running).values().filter_map(Weak::upgrade).collect();
            live.iter().for_each(|s| s.send(ToSite::Dark(yes)));
        }
    }

    fn has_films(&self) -> bool {
        let (on, soft) = film::mode();
        on && (soft || !self.settings.patient)
    }

    /// The process for a page, started if needed.
    pub fn get(&self, url: &Url, tab: u64) -> Result<Arc<Site>, String> {
        self.get_for(url, tab, None)
    }

    /// The same for a page in a frame.
    pub fn get_for(&self, url: &Url, tab: u64, guest: Option<Guest>) -> Result<Arc<Site>, String> {
        let mut key = key(url);
        if let Some(g) = &guest {
            let how = if g.alone { "elzárva " } else { "" };
            key = format!("{key} ({how}itt: {})", g.of);
        }
        let name = if self.settings.isolate { format!("{key}#{tab}") } else { key.clone() };
        // Held while starting, so that two tabs cannot start two of them.
        let mut running = lock(&self.running);
        if let Some(s) = running.get(&name).and_then(Weak::upgrade).filter(|s| !s.is_gone()) {
            return Ok(s);
        }
        running.retain(|_, s| s.strong_count() > 0);
        let site = self.start(key, guest).map_err(|e| format!("Az oldal folyamata nem indítható el: {e}"))?;
        running.insert(name, Arc::downgrade(&site));
        Ok(site)
    }

    pub fn live(&self) -> Vec<Arc<Site>> {
        let mut all: Vec<_> = lock(&self.running).values().filter_map(Weak::upgrade).collect();
        all.retain(|s| !s.is_gone());
        all.sort_by(|a, b| a.key.cmp(&b.key));
        all
    }

    fn start(&self, key: String, guest: Option<Guest>) -> std::io::Result<Arc<Site>> {
        let program = program()?;
        let (child, from, mut to) = os::spawn(&program, os::Role::Site)?;
        let (out, messages) = channel::<ToSite>();
        // Writing waits when the process is busy; the window must not.
        let queued = Arc::new(AtomicUsize::new(0));
        let written = queued.clone();
        let writer = std::thread::Builder::new().name("site-out".into()).stack_size(256 << 10);
        writer.spawn(move || {
            for m in messages {
                if wire::write(&mut to, &m).is_err() {
                    return;
                }
                if let ToSite::Socket { event, .. } = &m {
                    written.fetch_sub(size_of_event(event), Ordering::Relaxed);
                }
                if let ToSite::Way { news: Path::Came(_, _, data), .. }
                | ToSite::Grab { event: Held::Sound(data) | Held::Picture(_, _, data), .. } = &m
                {
                    written.fetch_sub(data.0.len(), Ordering::Relaxed);
                }
            }
        })?;
        let _ = out.send(ToSite::Hello(Box::new(Hello {
            language: self.engine.net.language.clone(),
            zone: fastshark_engine::time::zone().into(),
            fonts: self.engine.fonts.installed(),
            console: self.settings.console,
            patient: self.settings.patient,
            screen: fastshark_engine::page::screen(),
            films: self.has_films(),
            gl: gpu::is_on(),
            dark: fastshark_engine::css::color::prefers_dark(),
        })));
        let site = Arc::new(Site {
            id: self.next.fetch_add(1, Ordering::Relaxed),
            key,
            guest,
            out,
            child: Mutex::new(child),
            gone: AtomicBool::new(false),
            why: Mutex::default(),
            asked: Mutex::new(None),
            reports: Mutex::default(),
            served: Mutex::default(),
            origins: Mutex::default(),
            queued,
            seen: Mutex::default(),
            heard: Mutex::default(),
            films: OnceLock::new(),
            gl: OnceLock::new(),
            holds: Mutex::default(),
            allowed: Mutex::default(),
        });
        let ear = Ear {
            currents: Currents::default(),
            site: Arc::downgrade(&site),
            id: site.id,
            engine: self.engine.clone(),
            sink: self.sink.clone(),
            calls: Gate::new(),
            waiting: Gate::new(),
            sessions: self.sessions.clone(),
            sockets: Mutex::default(),
            speakers: Mutex::default(),
            ways: Mutex::default(),
            sound: OnceLock::new(),
            isolated: self.settings.isolate,
            patient: self.settings.patient,
            films: self.has_films(),
            gl: gpu::is_on(),
        };
        std::thread::Builder::new().name("site-in".into()).stack_size(1 << 20).spawn(move || ear.listen(from))?;
        Ok(site)
    }

    /// Asks the service worker for a page, if the site has any.
    pub fn serve(&self, url: &Url, tab: u64, guest: Option<Guest>) -> Option<Arrived> {
        if !services::is_allowed(url) || guest.as_ref().is_some_and(|g| g.alone) {
            return None;
        }
        let origin = origin(url);
        let place = guest.as_ref().map_or_else(|| origin.clone(), |g| format!("{origin}^{}", g.of));
        let length = self.engine.depot.call(&place, FileCall::Length(services::FILE.into()));
        if !matches!(length, FileAnswer::Number(1..)) {
            return None;
        }
        let site = self.get_for(url, tab, guest).ok()?;
        lock(&site.origins).insert(origin.clone());
        let (id, (tx, rx)) = (self.next.fetch_add(1, Ordering::Relaxed), sync_channel(1));
        lock(&site.served).insert(id, tx);
        site.send(ToSite::Serve { id, url: url.clone() });
        let page = rx.recv_timeout(Duration::from_secs(60));
        lock(&site.served).remove(&id);
        let page = page.ok()??;
        // It may only speak for itself.
        let mut at = if self::origin(&page.url) == origin { page.url } else { url.clone() };
        at.set_fragment(url.fragment());
        let body = Arc::new(page.body);
        Some(Arrived {
            url: at,
            posted: false,
            status: page.status,
            content_type: page.content_type,
            body,
            rules: page.rules,
            apart: false,
        })
    }

    /// Hands a document over to its process.
    pub fn open(&self, site: &Arc<Site>, o: Open) {
        lock(&self.sessions).entry(o.tab).or_default();
        lock(&site.origins).insert(origin(&o.url));
        site.send(ToSite::Open(Box::new(o)));
    }

    /// Tells a process how the page begins that it is about to get.
    pub fn foresee(&self, site: &Site, tab: u64, url: &Url, content_type: &str, start: &[u8]) {
        // Another process may be the one to show it.
        if key(url) == site.key {
            lock(&site.origins).insert(origin(url));
            let (url, content_type, start) = (url.clone(), content_type.to_string(), Blob(start.to_vec()));
            site.send(ToSite::Early { tab, url, content_type, start });
        }
    }

    /// Forgets what a closed tab kept.
    pub fn forget_tab(&self, tab: u64) {
        lock(&self.sessions).remove(&tab);
    }

    /// Asks all processes about their memory.
    pub fn reports(&self) -> Vec<(Arc<Site>, Report)> {
        let ask = |s: Arc<Site>| {
            let answer = s.report(self.next.fetch_add(1, Ordering::Relaxed));
            (s, answer)
        };
        let asked: Vec<_> = self.live().into_iter().map(ask).collect();
        let until = Instant::now() + Duration::from_secs(1);
        let get = |(s, answer): (Arc<Site>, Receiver<Report>)| {
            let r = answer.recv_timeout(until.saturating_duration_since(Instant::now()));
            (s, r.unwrap_or_default())
        };
        asked.into_iter().map(get).collect()
    }

    /// Bytes used by the browser and all its processes.
    pub fn memory(&self) -> usize {
        let own = os::memory_of(std::process::id()).unwrap_or(0);
        let of = |s: &Arc<Site>| s.film().into_iter().map(|f| f.0).chain([s.process()]);
        own + self.live().iter().flat_map(of).filter_map(os::memory_of).sum::<usize>()
    }
}

pub fn program() -> std::io::Result<PathBuf> {
    // A program that was replaced by an update must not be mixed with this one.
    if cfg!(target_os = "linux") { Ok("/proc/self/exe".into()) } else { std::env::current_exe() }
}

/// An answer that a process gets in parts.
#[derive(Default)]
struct Current {
    brake: Brake,
    /// Bytes that it has not taken yet.
    unread: Mutex<u64>,
    room: Condvar,
}

/// So many of them make the server wait.
const MAX_UNREAD: u64 = 4 << 20;
/// Answers that arrive at the same time, for one process.
const MAX_CURRENTS: usize = 1024;

type Currents = Arc<Mutex<HashMap<u64, Arc<Current>>>>;

impl Current {
    fn stop(&self) {
        self.brake.pull();
        drop(lock(&self.unread));
        self.room.notify_all();
    }

    /// Waits until there is room for more, and says whether anybody wants it.
    fn sent(&self, bytes: usize) -> bool {
        let mut n = lock(&self.unread);
        *n += bytes as u64;
        while *n > MAX_UNREAD && !self.brake.is_pulled() {
            n = self.room.wait(n).unwrap_or_else(PoisonError::into_inner);
        }
        !self.brake.is_pulled()
    }
}

/// Listens to one process.
struct Ear {
    currents: Currents,
    site: Weak<Site>,
    id: u64,
    engine: Arc<Engine>,
    sink: Sink,
    calls: Arc<Gate>,
    waiting: Arc<Gate>,
    sessions: Sessions,
    sockets: Mutex<HashMap<u64, Box<dyn Line>>>,
    speakers: Mutex<HashMap<u64, Box<dyn speech::Speaker>>>,
    ways: Mutex<HashMap<u64, Box<dyn Ways>>>,
    sound: OnceLock<Output>,
    /// Nobody listens.
    patient: bool,
    /// Each tab has its own process.
    isolated: bool,
    films: bool,
    gl: bool,
}

impl Ear {
    fn listen(self, from: os::Reader) {
        let mut from = BufReader::with_capacity(8 << 10, from);
        let (mut since, mut count) = (Instant::now(), 0);
        let mut pads = false;
        let end = loop {
            let m = match wire::read_up_to::<ToBrowser>(&mut from, MAX_MESSAGE) {
                Ok(m) => m,
                Err(e) => break e,
            };
            let Some(site) = self.site.upgrade() else { return };
            match m {
                ToBrowser::Broken(why) => *lock(&site.why) = why.chars().take(600).collect(),
                ToBrowser::Call { id, call } => self.call(&site, id, call),
                ToBrowser::Socket { id, action } => self.socket(&site, id, action),
                ToBrowser::Speech { id, action } => self.speech(&site, id, action),
                ToBrowser::Way { id, action } => self.way(&site, id, action),
                ToBrowser::Grab { id, action: action @ (None | Some(Hold::Stop(_))) } => {
                    let mut all = site.holds();
                    let is_over = match action {
                        Some(Hold::Stop(picture)) => all.get_mut(&id).is_some_and(|h| h.stop(picture)),
                        _ => true,
                    };
                    if is_over {
                        crate::notes::end(self.id, id);
                    }
                    let old = if is_over { all.remove(&id) } else { None };
                    drop((all, old));
                    // The tab does not say any more that it hears or sees.
                    if is_over {
                        let m = Box::new(ToBrowser::Grab { id, action: None });
                        let ticket = self.waiting.enter(MAX_WAITING);
                        (self.sink)(Event { site: self.id, what: What::Message(m, ticket) });
                    }
                }
                // The user has to be asked, so the window goes on with it.
                // The question to the user has to name everything.
                ToBrowser::Grab { id, action: Some(Hold::Open(ref page, ref wish)) }
                    if site.holds().len() >= MAX_HOLDS || !site.has_origin(&origin(page)) || !wish.is_one() =>
                {
                    site.refuse(id, Why::Denied);
                }
                // Whoever may show it does not need the window for it.
                ToBrowser::Grab { id, action: Some(Hold::Open(page, capture::Wanted { note: Some(n), .. })) }
                    if !n.ask =>
                {
                    let (sink, from, to) = (self.sink.clone(), self.id, page.clone());
                    let waiting = self.waiting.clone();
                    crate::notes::show(&site, id, &page, &n, move || {
                        let m = Box::new(ToBrowser::Seek(to.clone(), false));
                        sink(Event { site: from, what: What::Message(m, waiting.enter(MAX_WAITING)) });
                    });
                }
                ToBrowser::Seek(..) => {}
                ToBrowser::Film { id, action } if self.films => self.film(&site).act(id, action),
                ToBrowser::Film { .. } => {}
                ToBrowser::Gl { id, action } if self.gl => self.gl(&site).act(id, action),
                ToBrowser::Gl { .. } => {}
                ToBrowser::Took { id, bytes } => {
                    let current = lock(&self.currents).get(&id).cloned();
                    match (current, bytes) {
                        (Some(c), Some(n)) => {
                            let mut unread = lock(&c.unread);
                            *unread = unread.saturating_sub(n);
                            c.room.notify_all();
                        }
                        (Some(c), None) => c.stop(),
                        _ => {}
                    }
                }
                ToBrowser::Sound { device, on } if self.patient => {
                    if on {
                        site.send(ToSite::Sound { device, rate: 0, handle: 0 });
                    }
                }
                ToBrowser::Sound { device, on } => {
                    self.sound.get_or_init(|| Output::new(self.site.clone())).want(device, on);
                }
                ToBrowser::Heard { tab, part, sound } => {
                    let to = lock(&site.heard).get(&tab).cloned().unwrap_or_default();
                    let frames = if to.is_empty() { Vec::new() } else { unpacked(&sound.0) };
                    to.iter().filter_map(Weak::upgrade).for_each(|m| m.push((self.id, tab, part), &frames));
                }
                ToBrowser::Pads => {
                    if !std::mem::replace(&mut pads, true) {
                        crate::pads::watch(self.site.clone());
                    }
                }
                ToBrowser::Rumble { pad, time, strong, weak } if pads && site.is_seen() => {
                    let good = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                    os::rumble(pad.min(3), time.min(5000), good(strong), good(weak));
                }
                ToBrowser::Rumble { .. } => {}
                ToBrowser::Pong => *lock(&site.asked) = None,
                ToBrowser::Report { id, report } => {
                    if let Some(tx) = lock(&site.reports).remove(&id) {
                        let _ = tx.send(report);
                    }
                }
                ToBrowser::Served { id, page } => {
                    if let Some(tx) = lock(&site.served).remove(&id) {
                        let _ = tx.send(page);
                    }
                }
                m => {
                    if since.elapsed() > Duration::from_secs(1) {
                        (since, count) = (Instant::now(), 0);
                    }
                    count += 1;
                    if count > MAX_RATE {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let ticket = self.waiting.enter(MAX_WAITING);
                    (self.sink)(Event { site: self.id, what: What::Message(Box::new(m), ticket) });
                }
            }
        };
        lock(&self.currents).values().for_each(|c| c.stop());
        if let Some(site) = self.site.upgrade() {
            site.gone.store(true, Ordering::Relaxed);
            // It closes the line a moment before it is gone.
            let mut code = None;
            for _ in 0..20 {
                code = lock(&site.child).end();
                if code.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let code = code.unwrap_or_else(|| format!("érthetetlen üzenet: {end}"));
            let mut why = lock(&site.why);
            *why = if why.is_empty() { code } else { format!("{why} ({code})") };
            drop(why);
            // It may only have closed the line, or sent nonsense.
            site.kill();
            (self.sink)(Event { site: self.id, what: What::Gone });
        }
    }

    fn call(&self, site: &Arc<Site>, id: u64, call: Call) {
        // Nobody may speak for a page that was never opened there.
        let own = |origin: &str| lock(&site.origins).contains(origin);
        let alone = site.is_alone();
        let call = if alone { without_origin(call, own) } else { Some(call) };
        let Some(call) = call else { return site.send(ToSite::Reply { id, answer: Answer::Refused }) };
        let own = |origin: &str| alone || own(origin);
        let quick = match call {
            Call::Cookies { page } if own(&origin(&page)) => {
                Answer::Text(self.engine.net.cookies.for_scripts(&page, &site.partition(&page)))
            }
            Call::SetCookie { page, text } if own(&origin(&page)) => {
                self.engine.net.cookies.set_by_script(&text, &page, &site.partition(&page));
                Answer::Text(String::new())
            }
            // Several processes would not notice what the others change.
            Call::Store { tab: None, call: StoreCall::All { .. } } if self.isolated => {
                Answer::Stored(StoreAnswer::All(None))
            }
            Call::Store { tab, call } if own(call.origin()) => Answer::Stored(self.store(tab, placed(call, site))),
            Call::File { origin: ref asked, .. } if !own(asked) => Answer::Refused,
            Call::Devices { page } if own(&origin(&page)) => {
                let (weak, from) = (Arc::downgrade(site), origin(&page));
                // Asking the system for them takes a moment.
                let list = move || {
                    let all = crate::capture::devices();
                    let Some(site) = weak.upgrade() else { return };
                    let (hears, sees) = (
                        site.is_allowed(&from, capture::Kind::Microphone),
                        site.is_allowed(&from, capture::Kind::Camera),
                    );
                    let others = [capture::Kind::Place, capture::Kind::Clipboard];
                    let others = others.into_iter().filter(|k| site.is_allowed(&from, *k));
                    let others = others.map(|k| Named { kind: k as u8, id: "1".into(), name: "1".into() });
                    let notes = crate::notes::choice(&from).map(|y| {
                        let id = if y { "1" } else { "0" }.to_string();
                        Named { kind: capture::Kind::Notes as u8, name: id.clone(), id }
                    });
                    let others = others.chain(notes);
                    let named = all.into_iter().map(|d| {
                        let is_known = if d.kind == capture::Kind::Camera { sees } else { hears };
                        let kind = d.kind as u8;
                        if is_known { Named { kind, id: d.id, name: d.name } } else { Named::unknown(kind) }
                    });
                    site.send(ToSite::Reply { id, answer: Answer::Devices(named.chain(others).collect()) });
                };
                match std::thread::Builder::new().name("devices".into()).spawn(list) {
                    Ok(_) => return,
                    Err(_) => Answer::Refused,
                }
            }
            Call::Visit { page, to } if own(&origin(&page)) => {
                let ok = matches!(to.scheme(), "http" | "https") && crate::notes::may_visit(&page);
                if ok {
                    let m = Box::new(ToBrowser::Seek(to, true));
                    let ticket = self.waiting.enter(MAX_WAITING);
                    (self.sink)(Event { site: self.id, what: What::Message(m, ticket) });
                }
                Answer::Number(ok.into())
            }
            Call::Keeps { page } if own(&origin(&page)) => {
                let weak = Arc::downgrade(site);
                let look = move || {
                    let answer = Answer::Number(crate::keys::are_kept().into());
                    if let Some(site) = weak.upgrade() {
                        site.send(ToSite::Reply { id, answer });
                    }
                };
                match std::thread::Builder::new().name("keys".into()).spawn(look) {
                    Ok(_) => return,
                    Err(_) => Answer::Refused,
                }
            }
            Call::Get { ref page, .. } | Call::Fetch { ref page, .. } | Call::Part { ref page, .. }
                if !own(&origin(page)) =>
            {
                Answer::Refused
            }
            call @ Call::Fetch { .. } => match self.flow(site, id, call) {
                None => return,
                Some(a) => a,
            },
            Call::Get { .. } | Call::File { .. } | Call::Part { .. } => {
                let ticket = self.calls.enter(MAX_CALLS);
                // A closed page must not live on until some server answers.
                let (engine, partition) = (self.engine.clone(), page_of(&call).map(|p| site.partition(p)));
                let call = match call {
                    Call::File { origin, job } => Call::File { origin: site.place(&origin), job },
                    call => call,
                };
                let site = Arc::downgrade(site);
                let work = move || {
                    let _ticket = ticket;
                    let answer = ask_network(&engine, call, &partition.unwrap_or_default());
                    if let Some(site) = site.upgrade() {
                        site.send(ToSite::Reply { id, answer });
                    }
                };
                match std::thread::Builder::new().name("request".into()).stack_size(1 << 20).spawn(work) {
                    Ok(_) => return,
                    Err(_) => Answer::Failed("nincs elég erőforrás".into()),
                }
            }
            _ => Answer::Refused,
        };
        site.send(ToSite::Reply { id, answer: quick });
    }

    /// Answers a request of a script part by part, or right away if it cannot.
    fn flow(&self, site: &Arc<Site>, id: u64, call: Call) -> Option<Answer> {
        let Call::Fetch { url, method, headers, body, credentials, cors, page, manner } = call else {
            return Some(Answer::Refused);
        };
        let current = Arc::new(Current::default());
        {
            let mut all = lock(&self.currents);
            if all.len() >= MAX_CURRENTS || all.contains_key(&id) {
                return Some(Answer::Failed("túl sok egyidejű kérés".into()));
            }
            all.insert(id, current.clone());
        }
        // A server that takes its time must not keep others waiting for long.
        let mut ticket = Some(self.calls.enter(MAX_CALLS));
        let partition = site.partition(&page);
        let (engine, site, currents) = (self.engine.clone(), Arc::downgrade(site), self.currents.clone());
        let work = move || {
            let tell = |answer: Answer| match site.upgrade() {
                Some(s) => s.send(ToSite::Reply { id, answer }),
                None => current.stop(),
            };
            let (body, brake) = (body.map(|b| b.0), current.brake.clone());
            let page = &page;
            let f = Fetch { url, method, headers, body, credentials, cors, page, partition: &partition, manner, brake };
            let result = engine.net.fetch(&f, &mut |part| {
                ticket = None;
                match part {
                    Flow::Head(h) => {
                        let (url, redirected, status, status_text) = (h.url, h.redirected, h.status, h.status_text);
                        tell(Answer::Head { url, redirected, status, status_text, headers: h.headers, kind: h.kind });
                        !current.brake.is_pulled()
                    }
                    // A message has a limit.
                    Flow::Data(d) if d.len() > 1 << 20 => d.chunks(1 << 20).all(|p| {
                        tell(Answer::Data(Blob(p.to_vec())));
                        current.sent(p.len())
                    }),
                    Flow::Data(d) => {
                        let n = d.len();
                        tell(Answer::Data(Blob(d)));
                        current.sent(n)
                    }
                }
            });
            lock(&currents).remove(&id);
            tell(result.map_or_else(Answer::Failed, |()| Answer::End));
        };
        match std::thread::Builder::new().name("request".into()).stack_size(1 << 20).spawn(work) {
            Ok(_) => None,
            Err(_) => {
                lock(&self.currents).remove(&id);
                Some(Answer::Failed("nincs elég erőforrás".into()))
            }
        }
    }

    /// Lines that end with the process, because they are kept in here.
    fn socket(&self, site: &Arc<Site>, id: u64, action: SocketAction) {
        let mut all = lock(&self.sockets);
        let act = match action {
            SocketAction::Connect { url, page, protocols, way } => {
                let own = lock(&site.origins).contains(&origin(&page));
                let known = match way {
                    Some(_) => url.scheme() == "https",
                    None => matches!(url.scheme(), "ws" | "wss" | "http" | "https"),
                };
                let way = way.map(|w| Way { hashes: w.into_iter().map(|b| b.0).collect() });
                if !own || !known || all.len() >= MAX_SOCKETS || all.contains_key(&id) {
                    let event = SocketEvent::Closed { code: 1006, reason: String::new(), clean: false };
                    site.send(ToSite::Socket { id, event });
                    return;
                }
                let (weak, queued) = (Arc::downgrade(site), site.queued.clone());
                let tell = move |e: socket::Event| {
                    let Some(site) = weak.upgrade() else { return };
                    let event = match e {
                        socket::Event::Open { protocol } => SocketEvent::Open(protocol),
                        socket::Event::News(n) => SocketEvent::News(n),
                        socket::Event::Text(t) => SocketEvent::Text(t),
                        socket::Event::Data(d) => SocketEvent::Data(Blob(d)),
                        socket::Event::Sent(n) => SocketEvent::Sent(n),
                        socket::Event::Closed { code, reason, clean } => SocketEvent::Closed { code, reason, clean },
                    };
                    site.queued.fetch_add(size_of_event(&event), Ordering::Relaxed);
                    site.send(ToSite::Socket { id, event });
                };
                let waiting = move || queued.load(Ordering::Relaxed);
                let on = Listener { tell: Box::new(tell), waiting: Box::new(waiting) };
                let partition = site.partition(&page);
                let page = if site.is_alone() { nowhere() } else { page };
                all.insert(id, self.engine.net.connect(Connect { url, page, protocols, way }, &partition, on));
                return;
            }
            SocketAction::HangUp => {
                all.remove(&id);
                return;
            }
            SocketAction::Deed(d) => Action::Deed(d),
            SocketAction::Text(t) => Action::Text(t),
            SocketAction::Data(d) => Action::Data(d.0),
            SocketAction::Close(c, r) => Action::Close(c, r),
        };
        if let Some(l) = all.get(&id) {
            l.act(act);
        }
    }

    /// Packets of calls to other browsers. Where they may go is decided in
    /// `rtc/ways.rs`, on this side.
    fn way(&self, site: &Arc<Site>, id: u64, step: Option<Step>) {
        let mut all = lock(&self.ways);
        let Some(step) = step else {
            all.remove(&id);
            return;
        };
        if !all.contains_key(&id) {
            if all.len() >= MAX_WAYS || lock(&site.origins).is_empty() {
                return;
            }
            let weak = Arc::downgrade(site);
            let tell = move |n: News| {
                let Some(site) = weak.upgrade() else { return };
                let news = match n {
                    News::Open(l) => Path::Open(l),
                    News::Found(n, l) => Path::Found(n, l),
                    News::Lost(way) => Path::Lost(way),
                    News::Came(way, from, data) => {
                        if site.queued.load(Ordering::Relaxed) > MAX_LATE {
                            return;
                        }
                        site.queued.fetch_add(data.len(), Ordering::Relaxed);
                        Path::Came(way, from, Blob(data))
                    }
                };
                site.send(ToSite::Way { id, news });
            };
            all.insert(id, Box::new(Direct::new(Arc::new(tell))));
        }
        if let Some(w) = all.get(&id) {
            w.act(match step {
                Step::Open => Act::Open,
                Step::Send(way, to, data) => Act::Send(way, to, data.0),
                Step::Find(n) => Act::Find(n),
                Step::Name(way, n) => Act::Name(way, n),
                Step::Line(way, to, n) => Act::Line(way, to, n),
            });
        }
    }

    fn gl<'s>(&self, site: &'s Arc<Site>) -> &'s Arc<gpu::Desk> {
        site.gl.get_or_init(|| {
            let (one, other) = (Arc::downgrade(site), Arc::downgrade(site));
            let say = move |id, event| {
                if let Some(s) = one.upgrade() {
                    s.send(ToSite::Gl { id, event });
                }
            };
            let share = move |m: &os::Memory, say: &mut dyn FnMut(u64)| {
                if let Some(s) = other.upgrade() {
                    s.share(m, say);
                }
            };
            gpu::Desk::new(Box::new(say), Box::new(share))
        })
    }

    fn film<'s>(&self, site: &'s Arc<Site>) -> &'s Arc<Desk> {
        site.films.get_or_init(|| {
            let (one, other) = (Arc::downgrade(site), Arc::downgrade(site));
            let tell = move |id, event| {
                if let Some(s) = one.upgrade() {
                    s.send(ToSite::Film { id, event });
                }
            };
            let share = move |m: &os::Memory, say: &mut dyn FnMut(u64)| {
                if let Some(s) = other.upgrade() {
                    s.share(m, say);
                }
            };
            Desk::new(Box::new(tell), Box::new(share), film::mode().1)
        })
    }

    fn speech(&self, site: &Arc<Site>, id: u64, action: Option<speech::Action>) {
        let mut all = lock(&self.speakers);
        let Some(mut action) = action else {
            all.remove(&id);
            return;
        };
        let Some(voices) = self.engine.speech.as_ref().filter(|_| !self.patient) else {
            site.send(ToSite::Speech { id, event: speech::Event::Voices(Vec::new()) });
            return;
        };
        if let speech::Action::Say(s) = &mut action {
            let bad = |v: f32| !v.is_finite();
            if s.text.encode_utf16().count() > MAX_SPEECH || bad(s.rate) || bad(s.pitch) || bad(s.volume) {
                site.send(ToSite::Speech { id, event: speech::Event::Failed(s.id) });
                return;
            }
        }
        if !all.contains_key(&id) {
            if all.len() >= MAX_SPEAKERS {
                return;
            }
            let weak = Arc::downgrade(site);
            let tell = move |event| {
                if let Some(site) = weak.upgrade() {
                    site.send(ToSite::Speech { id, event });
                }
            };
            all.insert(id, voices.open(Box::new(tell)));
        }
        all[&id].act(action);
    }

    fn store(&self, tab: Option<u64>, call: StoreCall) -> StoreAnswer {
        match tab {
            None => self.engine.storage.answer(call),
            Some(tab) => {
                let session = lock(&self.sessions).get(&tab).cloned();
                session.map_or(StoreAnswer::Done(false), |s| s.answer(call))
            }
        }
    }
}

fn size_of_event(e: &SocketEvent) -> usize {
    match e {
        SocketEvent::Text(t) => t.len(),
        SocketEvent::Data(d) => d.0.len(),
        SocketEvent::News(
            transport::News::Data { data, .. } | transport::News::Packet(data) | transport::News::Exported(_, data),
        ) => data.len(),
        _ => 0,
    }
}

/// As the engine names it for `localStorage`. Every local file is its own.
pub fn origin(url: &Url) -> String {
    match url.scheme() {
        "http" | "https" => url.origin().ascii_serialization(),
        _ => url.as_str().split(['#', '?']).next().unwrap_or_default().to_string(),
    }
}

/// The address of a page that counts as from nowhere.
fn nowhere() -> Url {
    Url::parse("about:blank").expect("constant address")
}

/// What is left of a request of a page that counts as from nowhere.
fn without_origin(call: Call, own: impl Fn(&str) -> bool) -> Option<Call> {
    let page = page_of(&call)?;
    if !own(&origin(page)) {
        return None;
    }
    match call {
        Call::Get { url, kind, reload, .. } => Some(Call::Get { url, kind, page: nowhere(), reload }),
        Call::Fetch { url, method, headers, body, credentials, manner, .. } => {
            let page = nowhere();
            Some(Call::Fetch { url, method, headers, body, credentials, cors: true, page, manner })
        }
        Call::Part { url, from, length, .. } => Some(Call::Part { url, page: nowhere(), from, length }),
        _ => None,
    }
}

fn page_of(call: &Call) -> Option<&Url> {
    match call {
        Call::Get { page, .. } | Call::Fetch { page, .. } | Call::Part { page, .. } => Some(page),
        Call::Cookies { page } | Call::SetCookie { page, .. } | Call::Devices { page } | Call::Keeps { page } => {
            Some(page)
        }
        Call::Visit { page, .. } => Some(page),
        Call::File { .. } | Call::Store { .. } => None,
    }
}

/// The same under the name that this process may use.
fn placed(mut call: StoreCall, site: &Site) -> StoreCall {
    call.set_origin(site.place(call.origin()));
    call
}

fn ask_network(engine: &Engine, call: Call, partition: &str) -> Answer {
    match call {
        Call::Get { url, kind, page, reload } => {
            let kind = match kind {
                Kind::Style => net::Kind::Style,
                Kind::Image => net::Kind::Image,
                Kind::Font => net::Kind::Font,
                Kind::Script => net::Kind::Script,
            };
            let r = Request {
                url: &url,
                kind,
                referrer: Some(&page),
                partition: Some(partition),
                post: None,
                reload,
                save: false,
            };
            match engine.net.get(&r) {
                Ok(r) => Answer::Got {
                    url: r.url,
                    status: r.status,
                    content_type: r.content_type,
                    body: Blob(r.body),
                    fresh_for: r.fresh_for,
                },
                Err(e) => Answer::Failed(e.to_string()),
            }
        }
        Call::Part { url, page, from, length } => match engine.net.part(&url, &page, partition, from, length) {
            Ok(p) => Answer::Part { bytes: Blob(p.bytes.into()), whole: p.whole, total: p.total },
            Err(e) => Answer::Failed(e),
        },
        Call::File { origin, job } => {
            let job = match job {
                FileJob::Names => FileCall::Names,
                FileJob::Length(n) => FileCall::Length(n),
                FileJob::Read { name, from, length } => FileCall::Read { name, from, length },
                FileJob::Append(n, b) => FileCall::Append(n, b.0),
                FileJob::Replace(n, b) => FileCall::Replace(n, b.0),
                FileJob::Remove(n) => FileCall::Remove(n),
            };
            match engine.depot.call(&origin, job) {
                FileAnswer::Names(n) => Answer::Names(n),
                FileAnswer::Bytes(b) => Answer::Bytes(Blob(b)),
                FileAnswer::Number(n) => Answer::Number(n),
                FileAnswer::Failed => Answer::Failed(String::new()),
            }
        }
        _ => Answer::Refused,
    }
}

/// The picture of the page on the screen. Only one process draws at a time.
#[derive(Default)]
pub struct Screen {
    /// Whose picture it is.
    pub tab: u64,
    site: Option<Arc<Site>>,
    picture: Option<Picture>,
    /// Tab, document and half of what was drawn last.
    front: Option<(u64, u64, u8)>,
    /// Shown until the first picture in a new size is ready.
    old: Option<(Picture, (u64, u64, u8))>,
}

impl Screen {
    /// Lets this process draw in this size, and no other.
    pub fn give_to(&mut self, tab: u64, site: Option<&Arc<Site>>, width: u32, height: u32) {
        let same = match (&self.site, site) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) && self.tab == tab,
            (None, None) => true,
            _ => false,
        };
        let fits = self.picture.as_ref().is_some_and(|p| (p.width, p.height) == (width, height));
        if same && (fits || site.is_none()) {
            return;
        }
        if !same {
            if let Some(s) = &self.site {
                s.send(ToSite::NoBuffer { tab: self.tab });
            }
            (self.picture, self.old) = (None, None);
        }
        if let (Some(p), Some(f)) = (self.picture.take(), self.front.take()) {
            self.old = Some((p, f));
        }
        self.front = None;
        (self.tab, self.site) = (tab, site.cloned());
        let Some(site) = site else { return };
        // A page may go from one of these to another one, so all count together.
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let Some(p) = Picture::new(id, width, height) else { return };
        if site.hand_over(p.memory(), |handle| ToSite::Buffer { tab, id: p.id, width, height, handle }) {
            self.picture = Some(p);
        }
    }

    /// A process says that it has drawn. Returns whether it is news.
    pub fn frame(&mut self, site: u64, tab: u64, doc: u64, buffer: u32, half: u8) -> bool {
        let Some(s) = self.site.as_ref().filter(|s| s.id == site) else { return false };
        if self.picture.as_ref().is_none_or(|p| p.id != buffer) || half > 1 {
            return false;
        }
        (self.front, self.old) = (Some((tab, doc, half)), None);
        s.tab(tab, TabInput::Shown);
        true
    }

    /// The picture of this document, if there is one.
    pub fn of(&self, tab: u64, doc: u64) -> Option<(&Picture, u8)> {
        let now = self.picture.as_ref().zip(self.front);
        let old = self.old.as_ref().map(|(p, f)| (p, *f));
        now.or(old).filter(|(_, f)| (f.0, f.1) == (tab, doc)).map(|(p, f)| (p, f.2))
    }
}

/// Runs `f` where there is enough stack for deep recursion.
pub fn with_stack(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new().name(name.into()).stack_size(STACK_SIZE).spawn(f).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_process_per_site() {
        let k = |s: &str| key(&Url::parse(s).expect("url"));
        assert_eq!(k("https://www.bank.hu/a"), k("https://netbank.bank.hu/"));
        assert_ne!(k("https://bank.hu/"), k("http://bank.hu/"));
        assert_ne!(k("https://bank.hu/"), k("https://bank.hu.rossz.com/"));
        assert_ne!(k("https://a.github.io/"), k("https://b.github.io/"));
        assert_eq!(k("file:///a.html"), k("file:///b/c.html"));
        assert_ne!(k("fastshark://data"), k("file:///data"));
        let o = |s: &str| origin(&Url::parse(s).expect("url"));
        assert_eq!(o("https://a.hu:443/x?y#z"), "https://a.hu");
        assert_eq!(o("file:///x/a.html?q#z"), "file:///x/a.html");
    }

    #[test]
    fn gates() {
        let g = Gate::new();
        let (a, _b) = (g.enter(2), g.enter(2));
        let (h, (tx, rx)) = (g.clone(), channel());
        std::thread::spawn(move || {
            let _c = h.enter(2);
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(a);
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }
}
