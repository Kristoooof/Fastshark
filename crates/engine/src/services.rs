//! Service workers: scripts of a site that answer the requests of its pages,
//! so that these work without a network.
//!
//! They live in the process of their site, each on a thread of its own that
//! ends when there is nothing to do. What is registered lies in a file of the
//! origin, together with the scripts, as they are needed without a network.

use crate::depot::{FileAnswer, FileCall};
use crate::net::{Answered, Fetch, Fetched, Flow, Kind, Net, Request, Response};
use crate::page::Engine;
use crate::script::{self, Inbox, Msg, Script, Setup, worker};
use crate::store::Site;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

/// The file of an origin.
pub const FILE: &str = "services";
const MAX_REGISTERED: usize = 20;
const MAX_SCRIPT: usize = 8 << 20;
const MAX_IMPORTS: usize = 200;
/// How long an event may take.
const PATIENCE: Duration = Duration::from_secs(60);
/// Whether a script has changed is looked up again after this time.
const FRESH: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Parsed,
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Parsed => "parsed",
            State::Installing => "installing",
            State::Installed => "installed",
            State::Activating => "activating",
            State::Activated => "activated",
            State::Redundant => "redundant",
        }
    }
}

/// One script, in one version.
pub struct Worker {
    pub id: u64,
    pub script: Url,
    pub module: bool,
    pub text: Arc<str>,
    state: Mutex<State>,
    /// Scripts that it has imported, by address.
    imports: Mutex<HashMap<String, Arc<str>>>,
    running: Mutex<Option<Script>>,
    /// It wants to hear about requests.
    pub fetches: AtomicBool,
    /// It wants to take over without waiting.
    pub hurry: AtomicBool,
}

struct Registration {
    id: u64,
    /// Unregistered, but some pages still have its worker.
    gone: bool,
    scope: Url,
    installing: Option<Arc<Worker>>,
    waiting: Option<Arc<Worker>>,
    active: Option<Arc<Worker>>,
    checked: Option<Instant>,
}

/// A page that may be controlled.
struct Client {
    number: u64,
    url: Url,
    inbox: Inbox,
    /// The registration that it was opened with, or that has claimed it.
    by: Option<u64>,
    /// Not a worker.
    page: bool,
}

#[derive(Default)]
struct Origin {
    loaded: bool,
    all: Vec<Registration>,
    clients: Vec<Client>,
    /// Counts changes.
    version: u64,
}

impl Origin {
    /// The closest registration for an address.
    fn scope_of(&self, u: &Url) -> Option<&Registration> {
        self.all.iter().filter(|r| !r.gone && is_in(&r.scope, u)).max_by_key(|r| r.scope.as_str().len())
    }

    fn seen(&self, client: Option<u64>) -> Seen {
        let one = |w: &Option<Arc<Worker>>| w.as_ref().map(|w| (w.id, w.script.to_string(), w.state().name()));
        let list =
            |r: &Registration| (r.id, r.scope.to_string(), [one(&r.installing), one(&r.waiting), one(&r.active)]);
        let by =
            self.clients.iter().find(|c| Some(c.number) == client).and_then(|c| self.by_id(c.by?)?.active.as_ref());
        Seen {
            version: self.version,
            by: by.map(|w| w.id),
            all: self.all.iter().filter(|r| !r.gone).map(list).collect(),
        }
    }

    fn by_id(&self, id: u64) -> Option<&Registration> {
        self.all.iter().find(|r| r.id == id)
    }
}

/// Who asks for something.
#[derive(Clone, Copy)]
pub enum Who<'a> {
    /// A script of a page, by the number of its world.
    Client(u64),
    /// A page that is only being opened.
    Page(&'a Url),
}

/// An event for a service worker.
pub enum Event {
    /// Answered once the script has run.
    Start,
    Install,
    Activate,
    /// A notification was chosen, or put away. With what the script said about it.
    Note(bool, String),
    Fetch(Box<Asked>),
}

/// What a page asks for.
pub struct Asked {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// `Request.mode` and `Request.destination`.
    pub mode: &'static str,
    pub destination: &'static str,
    pub referrer: String,
    pub client: u64,
}

/// `None` leaves the request to the network.
pub type Reply = Option<Result<Fetched, String>>;

#[derive(Default)]
pub struct Services {
    origins: Mutex<HashMap<String, Origin>>,
    tickets: Mutex<HashMap<u64, Sender<Reply>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn origin(u: &Url) -> String {
    u.origin().ascii_serialization()
}

fn is_in(scope: &Url, u: &Url) -> bool {
    scope.origin() == u.origin() && u.as_str().starts_with(scope.as_str())
}

/// Only pages that nobody can change on their way may have one.
pub fn is_allowed(page: &Url) -> bool {
    page.scheme() == "https" || matches!(page.host_str(), Some("localhost" | "127.0.0.1")) && page.scheme() == "http"
}

impl Worker {
    pub fn state(&self) -> State {
        *lock(&self.state)
    }

    pub fn import(&self, url: &str) -> Option<Arc<str>> {
        lock(&self.imports).get(url).cloned()
    }

    /// Another script that it wants, which is kept from now on.
    pub fn fetch_import(&self, engine: &Engine, site: &Site, url: &Url) -> Result<Arc<str>, String> {
        if let Some(t) = self.import(url.as_str()) {
            return Ok(t);
        }
        let (page, partition) = (&self.script, Some(&*site.partition));
        let r =
            Request { url, kind: Kind::Script, referrer: Some(page), partition, post: None, reload: true, save: false };
        let r = engine.net.get(&r).map_err(|e| e.to_string())?;
        if r.status >= 400 || r.content_type.starts_with("text/html") || r.body.len() > MAX_SCRIPT {
            return Err(format!("{url}: {} {}", r.status, r.content_type));
        }
        let text: Arc<str> = String::from_utf8_lossy(&r.body).into();
        let mut all = lock(&self.imports);
        if all.len() < MAX_IMPORTS {
            all.insert(url.to_string(), text.clone());
        }
        Ok(text)
    }

    /// Sends something, to a new thread if the last one has gone home.
    fn send(self: &Arc<Self>, engine: &Arc<Engine>, m: impl Fn() -> Msg) -> bool {
        let mut r = lock(&self.running);
        if let Some(s) = &*r
            && s.tell(m())
        {
            return true;
        }
        *r = self.start(engine);
        r.as_ref().is_some_and(|s| s.tell(m()))
    }

    fn start(self: &Arc<Self>, engine: &Arc<Engine>) -> Option<Script> {
        let page = crate::page::from_html(engine, &self.script, "");
        let setup = Setup {
            tab: 0,
            viewport: crate::Viewport { width: 0.0, height: 0.0 },
            scale: 1.0,
            visible: true,
            url: self.script.clone(),
            referrer: None,
            history: 1.into(),
            storage: Default::default(),
            verify: false,
            worker: Some(worker::Origin::service(self.clone())),
            files: Default::default(),
            kept: None,
            around: None,
            opener: None,
        };
        let log = |o| {
            if let script::Output::Log { level, text } = o
                && std::env::var_os("FASTSHARK_SERVICES").is_some()
            {
                eprintln!("[service {level}] {text}");
            }
        };
        script::start(engine.clone(), page, setup, Arc::new(log))
    }

    /// The thread has nothing to do. Returns false if there is something after
    /// all.
    pub fn rests(&self, has_more: impl FnOnce() -> bool) -> bool {
        let mut r = lock(&self.running);
        if has_more() {
            return false;
        }
        // It is that thread which calls here, so it must not wait for itself.
        *r = None;
        true
    }
}

/// The kind of an exception, and what it says.
pub type Refusal = (&'static str, String);

/// What a script knows of a registration: number, scope, and the workers that
/// install, wait and are active, with number, address and state.
pub type Registered = (u64, String, [Option<(u64, String, &'static str)>; 3]);

/// What a page knows. It goes along with every change, so that scripts see
/// one step after the other.
pub struct Seen {
    /// Counts the changes.
    pub version: u64,
    /// The worker that controls the page.
    pub by: Option<u64>,
    pub all: Vec<Registered>,
}

impl Services {
    fn with<X>(&self, engine: &Engine, of: &Url, f: impl FnOnce(&mut Origin) -> X) -> X {
        let name = origin(of);
        let mut all = lock(&self.origins);
        let o = all.entry(name.clone()).or_default();
        if !std::mem::replace(&mut o.loaded, true) {
            o.all = load(engine, &name);
        }
        f(o)
    }

    /// A page begins or ends. It hears about changes from now on.
    pub(crate) fn enter(&self, engine: &Arc<Engine>, number: u64, url: &Url, inbox: Inbox, page: bool) {
        if is_allowed(url) {
            let by = self.with(engine, url, |o| {
                let by = o.scope_of(url).filter(|r| r.active.is_some()).map(|r| r.id);
                o.clients.push(Client { number, url: url.clone(), inbox, by, page });
                by
            });
            if by.is_some() {
                let (engine, url) = (engine.clone(), url.clone());
                spawn(move || drop(engine.services.update(&engine, &url, None)));
            }
        }
    }

    pub fn leave(&self, engine: &Arc<Engine>, number: u64, url: &Url) {
        if !is_allowed(url) {
            return;
        }
        let waiting = self.with(engine, url, |o| {
            o.clients.retain(|c| c.number != number);
            let clients = &o.clients;
            o.all.retain(|r| !r.gone || clients.iter().any(|c| c.by == Some(r.id)));
            o.all.iter().any(|r| r.waiting.is_some())
        });
        if waiting {
            self.promote_soon(engine, url);
        }
    }

    pub fn promote_soon(&self, engine: &Arc<Engine>, url: &Url) {
        let (engine, url) = (engine.clone(), url.clone());
        spawn(move || engine.services.promote(&engine, &url));
    }

    /// A worker takes over all pages in its scope, now.
    pub fn claim(&self, engine: &Engine, w: &Worker) -> bool {
        let ok = self.with(engine, &w.script, |o| {
            let id = o.all.iter().find(|r| r.active.as_ref().is_some_and(|a| a.id == w.id)).map(|r| r.id);
            let Some(id) = id else { return false };
            let all: Vec<Option<u64>> = o.clients.iter().map(|c| o.scope_of(&c.url).map(|r| r.id)).collect();
            for (c, by) in o.clients.iter_mut().zip(all) {
                if by == Some(id) {
                    c.by = by;
                }
            }
            true
        });
        self.tell(engine, &w.script, w.id, None);
        ok
    }

    /// Says that a worker is in another state, or something else is new.
    fn tell(&self, engine: &Engine, of: &Url, id: u64, state: Option<State>) {
        self.with(engine, of, |o| {
            o.version += 1;
            let all: Vec<(u64, Seen)> = o.clients.iter().map(|c| (c.number, o.seen(Some(c.number)))).collect();
            let mut all: HashMap<u64, Seen> = all.into_iter().collect();
            o.clients.retain(|c| {
                all.remove(&c.number).is_some_and(|s| c.inbox.send(Msg::Services(id, state, Box::new(s))).is_ok())
            });
        });
    }

    pub fn seen(&self, engine: &Engine, page: &Url, client: Option<u64>) -> Seen {
        if !is_allowed(page) {
            return Seen { version: 0, by: None, all: Vec::new() };
        }
        self.with(engine, page, |o| o.seen(client))
    }

    /// Pages that a worker may talk to: number, address, whether it controls
    /// them, and whether they are pages at all.
    pub fn clients(&self, engine: &Engine, of: &Worker) -> Vec<(u64, String, bool, bool)> {
        self.with(engine, &of.script, |o| {
            let own = o.all.iter().find(|r| r.active.as_ref().is_some_and(|w| w.id == of.id)).map(|r| r.id);
            let all = o.clients.iter();
            all.map(|c| (c.number, c.url.to_string(), own.is_some() && c.by == own, c.page)).collect()
        })
    }

    pub(crate) fn to_client(&self, engine: &Engine, from: &Worker, number: u64, p: worker::Parcel) {
        let inbox =
            self.with(engine, &from.script, |o| o.clients.iter().find(|c| c.number == number).map(|c| c.inbox.clone()));
        if let Some(i) = inbox {
            let _ = i.send(Msg::Packed(worker::To::Service(from.id), p));
        }
    }

    pub fn to_worker(&self, engine: &Arc<Engine>, page: &Url, id: u64, client: u64, p: worker::Parcel) {
        if let Some(w) = self.by_id(engine, page, id) {
            w.send(engine, || Msg::Packed(worker::To::Client(client), p.clone()));
        }
    }

    pub fn by_id(&self, engine: &Engine, page: &Url, id: u64) -> Option<Arc<Worker>> {
        self.with(engine, page, |o| {
            let all = o.all.iter().flat_map(|r| [&r.installing, &r.waiting, &r.active]).flatten();
            all.into_iter().find(|w| w.id == id).cloned()
        })
    }

    /// Tells the worker of a registration about one of its notifications.
    pub fn note(&self, engine: &Arc<Engine>, page: &Url, registration: u64, is_click: bool, about: String) {
        let w = self.with(engine, page, |o| o.all.iter().find(|r| r.id == registration).and_then(|r| r.active.clone()));
        if let Some(w) = w {
            self.ask(engine, &w, Event::Note(is_click, about));
        }
    }

    /// Asks a worker and waits for what it says.
    fn ask(&self, engine: &Arc<Engine>, w: &Arc<Worker>, e: Event) -> Reply {
        let (ticket, answer) = self.ticket();
        let e = Mutex::new(Some(e));
        let sent = w.send(engine, || Msg::Service(ticket, lock(&e).take().map(Box::new)));
        let reply = if sent { answer.recv_timeout(PATIENCE).unwrap_or(None) } else { None };
        lock(&self.tickets).remove(&ticket);
        reply
    }

    fn ticket(&self) -> (u64, Receiver<Reply>) {
        let ((tx, rx), id) = (channel(), worker::next_id());
        lock(&self.tickets).insert(id, tx);
        (id, rx)
    }

    /// The worker is done with an event.
    pub fn done(&self, ticket: u64, r: Reply) {
        if let Some(t) = lock(&self.tickets).remove(&ticket) {
            let _ = t.send(r);
        }
    }

    // ---- Registering ----

    /// Registers a script. `done` gets the number of the registration, before
    /// anything happens with it.
    pub fn register(
        &self,
        engine: &Arc<Engine>,
        page: &Url,
        script: &Url,
        scope: Option<&Url>,
        module: bool,
        done: impl FnOnce(u64),
    ) -> Result<(), Refusal> {
        let same = script.origin() == page.origin() && scope.is_none_or(|s| s.origin() == page.origin());
        if !is_allowed(page) || !same {
            return Err(("SecurityError", "The origin of the script or the scope does not match.".into()));
        }
        let (text, allowed) = fetch_script(engine, page, script)?;
        let folder = script.join("./").map_err(|e| ("TypeError", e.to_string()))?;
        let scope = scope.unwrap_or(&folder).clone();
        let most = allowed.and_then(|a| script.join(&a).ok()).unwrap_or(folder);
        if !scope.path().starts_with(most.path()) {
            let m = format!("The path of the provided scope ('{}') is not under the max scope allowed.", scope.path());
            return Err(("SecurityError", m));
        }
        let text: Arc<str> = text.into();
        let same = |r: &Registration| {
            let newest = r.installing.as_ref().or(r.waiting.as_ref()).or(r.active.as_ref());
            newest.is_some_and(|w| w.script == *script && w.text == text && w.module == module)
        };
        let known = self.with(engine, page, |o| {
            let r = o.all.iter_mut().find(|r| !r.gone && r.scope == scope && same(r))?;
            r.checked = Some(Instant::now());
            Some(r.id)
        });
        if let Some(id) = known {
            done(id);
            return Ok(());
        }
        let w = Arc::new(new_worker(script.clone(), module, text.clone(), State::Installing));
        if !matches!(self.ask(engine, &w, Event::Start), Some(Ok(_))) {
            return Err(("TypeError", "ServiceWorker script evaluation failed".into()));
        }
        let (id, old) = self.with(engine, page, |o| {
            let at = o.all.iter().position(|r| !r.gone && r.scope == scope);
            if at.is_none() && o.all.len() >= MAX_REGISTERED {
                return Err(("QuotaExceededError", "Too many registrations.".to_string()));
            }
            let at = at.unwrap_or_else(|| {
                let id = worker::next_id();
                let r = Registration {
                    id,
                    gone: false,
                    scope,
                    installing: None,
                    waiting: None,
                    active: None,
                    checked: None,
                };
                o.all.push(r);
                o.all.len() - 1
            });
            let r = &mut o.all[at];
            r.checked = Some(Instant::now());
            Ok((r.id, r.installing.replace(w.clone())))
        })?;
        if let Some(o) = old {
            *lock(&o.state) = State::Redundant;
            self.tell(engine, page, o.id, Some(State::Redundant));
        }
        self.tell(engine, page, w.id, None);
        done(id);
        let (engine, page) = (engine.clone(), page.clone());
        spawn(move || engine.services.install(&engine, &page, id, w));
        Ok(())
    }

    fn install(&self, engine: &Arc<Engine>, page: &Url, id: u64, w: Arc<Worker>) {
        self.tell(engine, page, w.id, Some(State::Installing));
        let ok = matches!(self.ask(engine, &w, Event::Install), Some(Ok(_)));
        *lock(&w.state) = if ok { State::Installed } else { State::Redundant };
        let old = self.with(engine, page, |o| {
            let r = o.all.iter_mut().find(|r| r.id == id)?;
            if r.installing.as_ref().is_some_and(|i| i.id == w.id) {
                r.installing = None;
            }
            if ok { r.waiting.replace(w.clone()) } else { None }
        });
        if let Some(o) = old {
            *lock(&o.state) = State::Redundant;
            self.tell(engine, page, o.id, Some(State::Redundant));
        }
        if !ok {
            self.with(engine, page, |o| {
                o.all.retain(|r| r.id != id || r.active.is_some() || r.waiting.is_some() || r.installing.is_some());
            });
        }
        self.tell(engine, page, w.id, Some(w.state()));
        self.promote(engine, page);
    }

    /// Lets workers that wait take over, where nobody needs the old one.
    pub fn promote(&self, engine: &Arc<Engine>, page: &Url) {
        let next = self.with(engine, page, |o| {
            let clients = &o.clients;
            let ready = o.all.iter_mut().find(|r| {
                let used = r.active.is_some() && clients.iter().any(|c| c.by == Some(r.id));
                let hurry = |w: &Arc<Worker>| w.hurry.load(Ordering::Relaxed);
                r.waiting.as_ref().is_some_and(|w| !used || hurry(w))
            })?;
            let w = ready.waiting.take()?;
            *lock(&w.state) = State::Activating;
            let old = ready.active.replace(w.clone());
            Some((w, old))
        });
        let Some((w, old)) = next else { return };
        if let Some(o) = old {
            *lock(&o.state) = State::Redundant;
            *lock(&o.running) = None;
            self.tell(engine, page, o.id, Some(State::Redundant));
        }
        self.tell(engine, page, w.id, Some(State::Activating));
        self.ask(engine, &w, Event::Activate);
        *lock(&w.state) = State::Activated;
        self.save(engine, page);
        self.tell(engine, page, w.id, Some(State::Activated));
        self.promote(engine, page);
    }

    pub fn unregister(&self, engine: &Arc<Engine>, page: &Url, id: u64) -> bool {
        let gone = self.with(engine, page, |o| {
            let at = o.all.iter().position(|r| r.id == id && !r.gone)?;
            if o.clients.iter().any(|c| c.by == Some(id)) {
                o.all[at].gone = true;
                return Some([o.all[at].installing.take(), o.all[at].waiting.take(), None]);
            }
            let r = o.all.remove(at);
            Some([r.installing, r.waiting, r.active])
        });
        let Some(all) = gone else { return false };
        for w in all.into_iter().flatten() {
            *lock(&w.state) = State::Redundant;
            *lock(&w.running) = None;
            self.tell(engine, page, w.id, Some(State::Redundant));
        }
        self.tell(engine, page, 0, None);
        self.save(engine, page);
        true
    }

    /// Looks whether the scripts for a page have changed.
    pub fn update(&self, engine: &Arc<Engine>, page: &Url, only: Option<u64>) -> Result<(), Refusal> {
        if !is_allowed(page) {
            return Ok(());
        }
        let all: Vec<(Url, Url, bool)> = self.with(engine, page, |o| {
            let due = |r: &&mut Registration| match only {
                Some(id) => r.id == id && !r.gone,
                None => !r.gone && is_in(&r.scope, page) && r.checked.is_none_or(|c| c.elapsed() > FRESH),
            };
            let all = o.all.iter_mut().filter(due);
            all.filter_map(|r| {
                r.checked = Some(Instant::now());
                let w = r.active.as_ref().or(r.waiting.as_ref())?;
                Some((w.script.clone(), r.scope.clone(), w.module))
            })
            .collect()
        });
        for (script, scope, module) in all {
            self.register(engine, page, &script, Some(&scope), module, |_| {})?;
        }
        Ok(())
    }

    // ---- Requests ----

    /// The worker that answers for somebody.
    fn controller(&self, engine: &Engine, who: Who, page: &Url) -> Option<Arc<Worker>> {
        if !is_allowed(page) {
            return None;
        }
        self.with(engine, page, |o| {
            let r = match who {
                Who::Page(p) => o.scope_of(p)?,
                Who::Client(n) => o.by_id(o.clients.iter().find(|c| c.number == n)?.by?)?,
            };
            let itself = |w: &Worker| matches!(who, Who::Page(p) if *p == w.script);
            r.active.clone().filter(|w| matches!(w.state(), State::Activated | State::Activating) && !itself(w))
        })
    }

    fn answer(&self, engine: &Arc<Engine>, who: Who, page: &Url, asked: impl FnOnce(u64) -> Asked) -> Reply {
        let w = self.controller(engine, who, page).filter(|w| w.fetches.load(Ordering::Relaxed))?;
        while w.state() == State::Activating {
            std::thread::sleep(Duration::from_millis(5));
        }
        let client = if let Who::Client(n) = who { n } else { 0 };
        self.ask(engine, &w, Event::Fetch(Box::new(asked(client))))
    }

    /// Whether there may be a worker for a page.
    pub fn expects(&self, engine: &Engine, url: &Url) -> bool {
        self.controller(engine, Who::Page(url), url).is_some()
    }

    /// Opens a page through its worker, if it has one. What needs more than
    /// showing it is left to the browser.
    pub fn open(&self, engine: &Arc<Engine>, url: &Url) -> Option<Fetched> {
        let mut plain = url.clone();
        plain.set_fragment(None);
        let asked = |_| Asked {
            url: plain.clone(),
            method: "GET".into(),
            headers: vec![("accept".into(), "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".into())],
            body: None,
            mode: "navigate",
            destination: "document",
            referrer: String::new(),
            client: 0,
        };
        let r = self.answer(engine, Who::Page(url), url, asked)?.ok()?;
        let saves =
            |h: &(String, String)| h.0 == "content-disposition" && h.1.to_ascii_lowercase().contains("attachment");
        (matches!(r.kind, Answered::Basic | Answered::Cors) && !r.headers.iter().any(saves)).then_some(r)
    }

    /// The same for something that a page needs.
    pub fn get(&self, engine: &Arc<Engine>, r: &Request) -> Option<Result<Response, crate::Error>> {
        let page = r.referrer.filter(|p| is_allowed(p) && matches!(r.url.scheme(), "http" | "https"))?;
        let destination = match r.kind {
            Kind::Style => "style",
            Kind::Image => "image",
            Kind::Font => "font",
            Kind::Script => "script",
            Kind::Document => return None,
        };
        let asked = |client| Asked {
            url: r.url.clone(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            mode: if r.kind == Kind::Font { "cors" } else { "no-cors" },
            destination,
            referrer: page.to_string(),
            client,
        };
        Some(self.answer(engine, Who::Page(page), page, asked)?.map_err(Into::into).map(|f| {
            let content_type =
                f.headers.iter().find(|h| h.0 == "content-type").map(|h| h.1.clone()).unwrap_or_default();
            Response { status: f.status, ..crate::page::made(f.url, &content_type, f.body) }
        }))
    }

    /// The same for `fetch` and `XMLHttpRequest`.
    pub fn fetch(
        &self,
        engine: &Arc<Engine>,
        who: Who,
        f: &Fetch,
        sink: &mut crate::net::Sink,
    ) -> Option<Result<(), String>> {
        if !matches!(f.url.scheme(), "http" | "https") {
            return None;
        }
        let asked = |client| Asked {
            url: f.url.clone(),
            method: f.method.clone(),
            headers: f.headers.clone(),
            body: f.body.clone(),
            mode: if f.cors { "cors" } else { "no-cors" },
            destination: "",
            referrer: f.page.to_string(),
            client,
        };
        Some(self.answer(engine, who, f.page, asked)?.map(|mut r| {
            let body = std::mem::take(&mut r.body);
            if sink(Flow::Head(Box::new(r))) && !body.is_empty() {
                sink(Flow::Data(body));
            }
        }))
    }

    // ---- Files ----

    fn save(&self, engine: &Engine, page: &Url) {
        let name = origin(page);
        let mut out = Vec::new();
        self.with(engine, page, |o| {
            for r in o.all.iter().filter(|r| !r.gone) {
                let Some(w) = r.active.as_ref().or(r.waiting.as_ref()) else { continue };
                let imports = lock(&w.imports);
                let kind = match (w.module, w.fetches.load(Ordering::Relaxed)) {
                    (true, true) => "module fetch",
                    (true, false) => "module",
                    (false, true) => "fetch",
                    _ => "",
                };
                let mut parts = vec![r.scope.as_str(), w.script.as_str(), kind, &w.text];
                parts.extend(imports.iter().flat_map(|(k, v)| [k.as_str(), &**v]));
                out.extend((parts.len() as u32).to_le_bytes());
                for p in parts {
                    out.extend((p.len() as u32).to_le_bytes());
                    out.extend(p.as_bytes());
                }
            }
        });
        let call = if out.is_empty() { FileCall::Remove(FILE.into()) } else { FileCall::Replace(FILE.into(), out) };
        engine.depot.call(&name, call);
    }
}

/// An answer as a document. Its address may only be one of the same origin.
pub fn document(asked: &Url, f: Fetched) -> Response {
    let content_type = f.headers.iter().find(|h| h.0 == "content-type").map(|h| h.1.clone()).unwrap_or_default();
    let url = if f.url.origin() == asked.origin() { f.url } else { asked.clone() };
    let rules = |name: &str| {
        let all = f.headers.iter().filter(|h| h.0 == name).map(|h| &*h.1);
        all.collect::<Vec<_>>().join(",")
    };
    let rules = (rules("content-security-policy"), rules("content-security-policy-report-only"));
    Response { status: f.status, rules, ..crate::page::made(url, &content_type, f.body) }
}

fn asked_file(engine: &Engine, name: &str) -> FileAnswer {
    engine.depot.call(name, FileCall::Length(FILE.into()))
}

fn new_worker(script: Url, module: bool, text: Arc<str>, state: State) -> Worker {
    Worker {
        id: worker::next_id(),
        script,
        module,
        text,
        state: Mutex::new(state),
        imports: Mutex::default(),
        running: Mutex::new(None),
        fetches: false.into(),
        hurry: false.into(),
    }
}

/// What was registered earlier. A damaged file counts as none.
fn load(engine: &Engine, name: &str) -> Vec<Registration> {
    let FileAnswer::Number(length @ 1..) = asked_file(engine, name) else { return Vec::new() };
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < length && bytes.len() < 256 << 20 {
        let call = FileCall::Read { name: FILE.into(), from: bytes.len() as u64, length: 16 << 20 };
        match engine.depot.call(name, call) {
            FileAnswer::Bytes(b) if !b.is_empty() => bytes.extend(b),
            _ => return Vec::new(),
        }
    }
    read(&bytes, name).unwrap_or_default()
}

fn read(mut b: &[u8], name: &str) -> Option<Vec<Registration>> {
    let mut out = Vec::new();
    let count = |b: &mut &[u8]| {
        let (n, rest) = b.split_first_chunk::<4>()?;
        *b = rest;
        Some(u32::from_le_bytes(*n) as usize)
    };
    while !b.is_empty() && out.len() < MAX_REGISTERED {
        let parts = count(&mut b)?;
        let mut all: Vec<&str> = Vec::new();
        for _ in 0..parts {
            let n = count(&mut b)?;
            let (text, rest) = b.split_at_checked(n)?;
            all.push(std::str::from_utf8(text).ok()?);
            b = rest;
        }
        let [scope, script, kind, text, ref imports @ ..] = all[..] else { return None };
        let (scope, script) = (Url::parse(scope).ok()?, Url::parse(script).ok()?);
        if origin(&scope) != name || origin(&script) != name {
            return None;
        }
        let w = new_worker(script, kind.starts_with("module"), text.into(), State::Activated);
        *lock(&w.imports) = imports.chunks_exact(2).map(|p| (p[0].to_string(), Arc::from(p[1]))).collect();
        w.fetches.store(kind.ends_with("fetch"), Ordering::Relaxed);
        let (installing, waiting, active) = (None, None, Some(Arc::new(w)));
        out.push(Registration {
            id: worker::next_id(),
            gone: false,
            scope,
            installing,
            waiting,
            active,
            checked: None,
        });
    }
    Some(out)
}

fn spawn(f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name("service".into()).stack_size(crate::STACK_SIZE).spawn(f);
}

/// The text of a script, and the largest scope that the server allows.
fn fetch_script(engine: &Engine, page: &Url, script: &Url) -> Result<(String, Option<String>), Refusal> {
    let net: &Net = &engine.net;
    let site = engine.store.site(page);
    let f = Fetch {
        url: script.clone(),
        method: "GET".into(),
        headers: vec![("service-worker".into(), "script".into())],
        body: None,
        credentials: crate::net::Credentials::SameOrigin,
        cors: true,
        page,
        partition: &site.partition,
        manner: crate::net::Manner { cache: crate::net::CacheMode::NoCache, ..Default::default() },
        brake: Default::default(),
    };
    let r = net.fetch_whole(&f).map_err(|e| ("TypeError", e))?;
    let header = |n: &str| r.headers.iter().find(|h| h.0 == n).map(|h| h.1.clone());
    let kind = header("content-type").unwrap_or_default().to_ascii_lowercase();
    if !(200..300).contains(&r.status) || r.body.len() > MAX_SCRIPT || r.kind != Answered::Basic || r.redirected {
        return Err((
            "TypeError",
            format!("Failed to register a ServiceWorker: bad HTTP response code ({}).", r.status),
        ));
    }
    if !(kind.contains("javascript") || kind.contains("ecmascript")) {
        return Err(("SecurityError", format!("The script has an unsupported MIME type ('{kind}').")));
    }
    Ok((String::from_utf8_lossy(&r.body).into_owned(), header("service-worker-allowed")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_files() {
        let mut good = Vec::new();
        let parts = ["https://a.hu/x/", "https://a.hu/sw.js", "fetch", "onfetch = 1", "https://a.hu/i.js", "1"];
        good.extend((parts.len() as u32).to_le_bytes());
        for p in parts {
            good.extend((p.len() as u32).to_le_bytes());
            good.extend(p.as_bytes());
        }
        let all = read(&good, "https://a.hu").expect("readable");
        assert_eq!((all.len(), all[0].scope.path()), (1, "/x/"));
        assert!(all[0].active.as_ref().is_some_and(|w| w.import("https://a.hu/i.js").is_some()));
        assert!(read(&good, "https://b.hu").is_none());
        for n in 1..good.len() {
            assert!(read(&good[..n], "https://a.hu").is_none(), "{n}");
        }
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0xFF;
            let _ = read(&bad, "https://a.hu");
        }
    }
}
