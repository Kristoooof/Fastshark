//! Finding, fetching and running the scripts of a page in the right order.

use super::nodes::{self, text_value, wrap};
use super::{Msg, Output, World, fire, hook, listens, report, world};
use crate::STACK_SIZE;
use crate::dom::{Document, NodeId};
use crate::fast::{HashMap, HashSet};
use crate::html;
use crate::net::{Credentials, Fetch, Kind, Request};
use crate::page::{Engine, decode, resolve};
use crate::rules::{Asker, What};
use crate::store::{self, Site};
use fastshark_js::code::{Code, Source};
use fastshark_js::module::request_parts;
use fastshark_js::value::{Obj, Value};
use fastshark_js::vm::Vm;
use fastshark_js::{compiler, parser};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

pub type Loaded = Result<Arc<Code>, String>;

/// The load event waits no longer than this for pictures and styles.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    Loading,
    Interactive,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Type {
    Classic,
    Module,
    ImportMap,
}

enum State {
    Waiting,
    Ready(Loaded),
    /// All parts of this module are there.
    Module(Result<u32, String>),
}

struct Job {
    ticket: u64,
    node: NodeId,
    external: bool,
    state: State,
}

enum Then {
    Run(u64),
    /// Settles the promise of an `import()`.
    Import(usize),
}

enum Module {
    Loading,
    Added(u32, Vec<String>),
    Failed(String),
}

#[derive(Default)]
pub struct Loader {
    /// Scripts that ran or never will.
    pub started: HashSet<NodeId>,
    /// Scripts that `async = false` keeps in order.
    pub ordered: HashSet<NodeId>,
    /// Those that wait for each other.
    queue: VecDeque<Job>,
    /// Run once the document is complete.
    deferred: VecDeque<Job>,
    /// Run as soon as they arrive.
    free: Vec<Job>,
    pub current: Option<NodeId>,
    /// Where `document.write` goes on.
    write_at: Option<NodeId>,
    /// The last that scripts of the head have written into the body.
    shown: Option<NodeId>,
    modules: HashMap<String, Module>,
    roots: Vec<(String, Then)>,
    imports: Vec<(String, String)>,
    /// Code stays shared as long as the page is open.
    codes: Vec<Arc<Code>>,
    /// Scripts that ran in another page, which their nodes just leave.
    pub ended: Vec<NodeId>,
    pub waiting: usize,
    pub settled: bool,
    pub scrolled: bool,
    /// What has scrolled since the last picture.
    pub moved: Vec<NodeId>,
    /// Somebody began to watch the layout.
    pub watch: bool,
    /// The deferred scripts have run.
    content_done: bool,
    /// A script writes the page anew, and has not closed it yet; `Some(true)`
    /// before the first piece.
    open: Option<bool>,
    /// It did so.
    pub written: bool,
}

impl Loader {
    /// Compiled code stays there for other tabs as long as somebody has it.
    pub fn keep(&mut self, c: Arc<Code>) {
        self.codes.push(c);
    }

    pub fn has_work(&self) -> bool {
        let ready = |j: Option<&Job>| j.is_some_and(|j| !matches!(j.state, State::Waiting));
        ready(self.queue.front()) || ready(self.deferred.front()) || self.free.iter().any(|j| ready(Some(j)))
    }

    fn job(&mut self, ticket: u64) -> Option<&mut Job> {
        self.queue.iter_mut().chain(&mut self.deferred).chain(&mut self.free).find(|j| j.ticket == ticket)
    }
}

fn type_of(doc: &Document, n: NodeId) -> Option<Type> {
    let t = doc.attr(n, "type").or_else(|| doc.attr(n, "language")).unwrap_or_default().trim().to_ascii_lowercase();
    let t = t.split(';').next().unwrap_or_default().trim();
    match t {
        "module" => Some(Type::Module),
        "importmap" => Some(Type::ImportMap),
        _ if doc.attr(n, "nomodule").is_some() => None,
        ""
        | "text/javascript"
        | "application/javascript"
        | "application/x-javascript"
        | "text/ecmascript"
        | "application/ecmascript"
        | "text/jscript"
        | "javascript"
        | "text/x-javascript" => Some(Type::Classic),
        _ => None,
    }
}

pub fn compile(name: &str, text: &str, module: bool) -> Loaded {
    let source = Source::new(name, text);
    let code = parser::parse(&source.text(), module).and_then(|p| compiler::compile(&p, source.clone()));
    let code = if source.len() > 128 << 10 { code.map(without_holes) } else { code };
    if source.len() > 1 << 20 {
        crate::release_memory();
    }
    code.map_err(|e| {
        let (line, column) = source.place(e.pos);
        format!("SyntaxError: {} ({name}:{line}:{column})", e.message)
    })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// See [`Code::moved`].
fn without_holes(code: Arc<Code>) -> Arc<Code> {
    let (from, to) = (Mutex::new(Some(code)), Mutex::new(None));
    let work = || {
        let code = lock(&from).take();
        *lock(&to) = code.map(Code::moved);
    };
    std::thread::scope(|s| {
        let thread = std::thread::Builder::new().name("move".into()).stack_size(STACK_SIZE);
        // Without a thread it stays as it is.
        let _ = thread.spawn_scoped(s, work).map(|t| t.join());
    });
    let old = lock(&from).take();
    lock(&to).take().or(old).unwrap_or_else(|| unreachable!("code is in one of them"))
}

/// Compiled code, shared between the tabs of the site.
fn shared(
    engine: &Engine,
    site: &Site,
    key: &str,
    name: &str,
    module: bool,
    fetch: impl FnOnce() -> Result<store::Fetched<String>, crate::Error>,
) -> Loaded {
    let build = |body: Vec<u8>, content_type: String| {
        // The type `text/plain` would mean the encoding of old text files.
        let text = decode(&body, &content_type).0;
        // Data is never run: an empty module carries its text.
        let is_data = request_parts(key).1.is_some();
        let code = compile(name, if is_data { "" } else { &text }, module)?;
        let mut code = Arc::try_unwrap(code).map_err(|_| "foglalt kód".to_string())?;
        if is_data {
            code.source = Source::new(name, &text);
        }
        Ok(code)
    };
    site.scripts.get(key, &engine.store.counters, fetch, build).map_err(|e| e.to_string())
}

pub fn external(engine: &Engine, site: &Arc<Site>, page: &Url, url: &Url, module: bool) -> Loaded {
    fetch_code(engine, site, page, url, module, false)
}

fn is_json(content_type: &str) -> bool {
    let t = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    matches!(&*t, "application/json" | "text/json") || t.ends_with("+json")
}

fn fetch_code(engine: &Engine, site: &Arc<Site>, page: &Url, url: &Url, module: bool, json: bool) -> Loaded {
    let key = format!("{}{url}{}", if module { "module " } else { "" }, if json { "\0json" } else { "" });
    let (start, got) = (Instant::now(), Cell::default());
    let code = shared(engine, site, &key, url.as_str(), module, || {
        // Modules of other sites need their permission, as in `fetch`.
        if module && matches!(url.scheme(), "http" | "https" | "data") {
            let r = engine.net.fetch_whole(&Fetch {
                url: url.clone(),
                method: "GET".into(),
                headers: Vec::new(),
                body: None,
                credentials: Credentials::SameOrigin,
                cors: true,
                page,
                partition: &site.partition,
                manner: Default::default(),
                brake: Default::default(),
            })?;
            if r.status >= 400 {
                return Err(format!("{url}: {}", r.status).into());
            }
            got.set((r.status, r.body.len()));
            let ct = r.headers.iter().find(|h| h.0 == "content-type").map(|h| h.1.clone()).unwrap_or_default();
            if json != is_json(&ct) {
                return Err(format!("{url}: {ct}").into());
            }
            return Ok(store::Fetched { body: r.body, fresh_for: Duration::from_secs(60), meta: ct });
        }
        let r = engine.get(&Request {
            url,
            kind: Kind::Script,
            referrer: Some(page),
            partition: Some(&site.partition),
            post: None,
            reload: false,
            save: false,
        })?;
        if r.status >= 400 || r.content_type.starts_with("text/html") || r.content_type.starts_with("image/") {
            return Err(format!("{url}: {} {}", r.status, r.content_type).into());
        }
        got.set((r.status, r.body.len()));
        Ok(store::Fetched { body: r.body, fresh_for: r.fresh_for, meta: r.content_type })
    });
    site.loaded(page, url, "script", start, got.get());
    let code = code?;
    super::habits::prepare(engine, site, super::host::storage_origin(page), &code);
    Ok(code)
}

/// Scripts that were loaded before the page asked for them, so that they stay in
/// the store until then.
pub type Preloaded = Arc<Mutex<Vec<Arc<Code>>>>;

/// Starts loading the scripts that came with the page, while its styles are
/// still being read.
pub fn preload(engine: &Engine, site: &Arc<Site>, page: &Url, base: &Url, doc: &Document) -> Preloaded {
    let out = Preloaded::default();
    let Some(engine) = engine.me() else { return out };
    let address = |n: NodeId| {
        let href = match doc.tag(n)? {
            "script" if type_of(doc, n) == Some(Type::Classic) && doc.closest(n, "template").is_none() => {
                doc.attr(n, "src")
            }
            "link" if doc.attr(n, "rel") == Some("preload") && doc.attr(n, "as") == Some("script") => {
                doc.attr(n, "href")
            }
            _ => None,
        };
        resolve(base, page, href.filter(|h| !h.trim().is_empty())?)
    };
    let mut all: Vec<Url> = Vec::new();
    for u in doc.descendants(Document::ROOT).filter_map(address) {
        if all.len() < 12 && !all.contains(&u) {
            all.push(u);
        }
    }
    for u in all {
        let (engine, site, page, out) = (engine.clone(), site.clone(), page.clone(), out.clone());
        let work = move || {
            if let (Ok(code), Ok(mut l)) = (external(&engine, &site, &page, &u, false), out.lock()) {
                l.push(code);
            }
        };
        let _ = std::thread::Builder::new().name("preload".into()).stack_size(STACK_SIZE).spawn(work);
    }
    out
}

fn inline(w: &World, text: &str, module: bool) -> Loaded {
    let hash = Sha256::digest(text.as_bytes()).iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    let key = format!("{}inline {hash}", if module { "module " } else { "" });
    let fetch = || {
        let meta = "text/javascript;charset=utf-8".to_string();
        Ok(store::Fetched { body: text.as_bytes().to_vec(), fresh_for: Duration::from_secs(3600), meta })
    };
    shared(&w.engine, &w.page.site, &key, w.url.as_str(), module, fetch)
}

/// A script that the page has made itself, with an address from
/// `URL.createObjectURL`.
fn own_file(w: &World, url: &Url, module: bool) -> Loaded {
    let files = w.files.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_, bytes) = files.get(url.as_str()).ok_or_else(|| format!("{url}: nincs ilyen fájl"))?;
    let text = String::from_utf8_lossy(bytes);
    compile(url.as_str(), text.strip_prefix('\u{feff}').unwrap_or(&text), module)
}

enum Where {
    Queue,
    /// Before everything that waits already, for `document.write`.
    Front,
    Deferred,
    Free,
}

/// Starts loading a script; it runs when its turn comes.
/// `written`: it stands in the markup.
fn enqueue(vm: &mut Vm, n: NodeId, t: Type, place: Where, written: bool) {
    let w = world(vm);
    let ticket = w.id();
    let src = w.doc().attr(n, "src").map(str::to_string);
    let url = src.as_deref().map(|s| resolve(&w.base(), &w.url, s).filter(|_| !s.trim().is_empty()));
    let external_script = url.is_some();
    let mut state = State::Waiting;
    // What a script puts in is trusted more than what stands in the markup.
    let who = Asker { place: Some((&w.dom.doc, n)), written };
    match (t, url) {
        (_, Some(Some(u))) if !w.page.rules.allows_for(What::Script, who, &u) => {
            state = State::Ready(Err(format!("{u}: a lap szabályai nem engedik")));
        }
        (_, None) if !w.page.rules.allows_text(What::Script, who, &w.doc().text_content(n)) => return,
        (_, Some(None)) => state = State::Ready(Err("hibás cím".into())),
        (Type::Module, Some(Some(u))) => {
            w.loader.roots.push((u.to_string(), Then::Run(ticket)));
            request_module(w, u.as_str(), true);
        }
        (Type::Module, None) => {
            let text = w.doc().text_content(n);
            let name = format!("{}#inline-{ticket}", w.url);
            w.loader.roots.push((name.clone(), Then::Run(ticket)));
            w.loader.modules.insert(name.clone(), Module::Loading);
            let result = inline(w, &text, true);
            let _ = w.inbox.send(Msg::Module { url: name, result });
        }
        (_, Some(Some(u))) if u.scheme() == "blob" => state = State::Ready(own_file(w, &u, false)),
        (_, Some(Some(u))) => {
            let (engine, site, page) = (w.engine.clone(), w.page.site.clone(), w.url.clone());
            w.background(move |tx| {
                let _ = tx.send(Msg::Script { ticket, result: external(&engine, &site, &page, &u, false) });
            });
        }
        (_, None) => {
            let text = w.doc().text_content(n);
            state = State::Ready(inline(w, &text, false));
        }
    }
    let job = Job { ticket, node: n, external: external_script, state };
    match place {
        Where::Queue => w.loader.queue.push_back(job),
        Where::Front => w.loader.queue.push_front(job),
        Where::Deferred => w.loader.deferred.push_back(job),
        Where::Free => w.loader.free.push(job),
    }
}

fn read_import_map(w: &mut World, n: NodeId) {
    let text = w.doc().text_content(n);
    let base = w.base();
    // Read without running anything: `{"imports": {"name": "address"}}`.
    let mut vm = Vm::new();
    vm.set_global_value("text", text_value(&text));
    let code = "Object.entries(JSON.parse(text).imports || {}).flat().join('\\n')";
    let Ok(v) = vm.enter(|vm| vm.run_script("importmap", code)) else { return };
    let all = vm.display(&v);
    let mut lines = all.lines();
    while let (Some(k), Some(v)) = (lines.next(), lines.next()) {
        if let Ok(u) = base.join(v) {
            w.loader.imports.push((k.into(), u.into()));
        }
    }
    // Longer names are more specific.
    w.loader.imports.sort_by_key(|i| std::cmp::Reverse(i.0.len()));
}

/// Finds the scripts that came with the page.
pub fn begin(vm: &mut Vm) {
    let doc = world(vm).dom.doc.clone();
    let scripts = doc.descendants(Document::ROOT).filter(|n| doc.tag(*n) == Some("script"));
    for n in scripts.filter(|n| doc.closest(*n, "template").is_none()) {
        let has = |a: &str| doc.attr(n, a).is_some();
        let Some(t) = type_of(&doc, n) else { continue };
        world(vm).loader.started.insert(n);
        let is_external = has("src");
        if !is_external && doc.first_child(n).is_none() {
            world(vm).loader.started.remove(&n);
            continue;
        }
        let place = match t {
            Type::ImportMap => {
                read_import_map(world(vm), n);
                continue;
            }
            _ if has("async") && (is_external || t == Type::Module) => Where::Free,
            Type::Module => Where::Deferred,
            Type::Classic if has("defer") && is_external => Where::Deferred,
            Type::Classic => Where::Queue,
        };
        enqueue(vm, n, t, place, true);
    }
    for n in doc.deep(Document::ROOT) {
        if doc.tag(n) == Some("iframe") && doc.closest(n, "template").is_none() {
            super::frames::connected(vm, n);
        }
    }
}

/// A script was put into the page, or got its address there.
pub fn script_connected(vm: &mut Vm, n: NodeId) {
    let w = world(vm);
    let doc = w.dom.doc.clone();
    let external = doc.attr(n, "src").is_some();
    if w.loader.started.contains(&n) || !external && doc.first_child(n).is_none() {
        return;
    }
    let Some(t) = type_of(&doc, n) else { return };
    w.loader.started.insert(n);
    match t {
        Type::ImportMap => read_import_map(w, n),
        Type::Classic if !external => {
            let who = Asker { place: Some((&doc, n)), written: w.loader.ordered.contains(&n) };
            if !w.page.rules.allows_text(What::Script, who, &doc.text_content(n)) {
                return;
            }
            let code = inline(w, &doc.text_content(n), false);
            run_classic(vm, n, code, false);
        }
        _ => {
            let written = w.loader.write_at.is_some() && w.loader.ordered.contains(&n);
            let place = match () {
                () if written && doc.attr(n, "async").is_none() => Where::Front,
                () if w.loader.ordered.contains(&n) => Where::Queue,
                () => Where::Free,
            };
            let in_markup = w.loader.ordered.contains(&n);
            enqueue(vm, n, t, place, in_markup);
        }
    }
}

/// `document.open`: everything goes, and `write` begins a new page.
pub fn open(vm: &mut Vm) {
    let w = world(vm);
    if w.ready != Ready::Complete || w.loader.open.is_some() {
        return;
    }
    nodes::clear(vm, Document::ROOT);
    let w = world(vm);
    (w.ready, w.loader.open, w.loader.written) = (Ready::Loading, Some(true), true);
    w.loader.content_done = false;
    w.started = Instant::now();
}

/// `document.close`
pub fn close(vm: &mut Vm) {
    let w = world(vm);
    if let Some(empty) = w.loader.open.take() {
        // Even an empty page has its three elements.
        if empty {
            write_first(vm, "");
        }
        world(vm).wants_frame = true;
    }
}

/// The first piece of a new page.
fn write_first(vm: &mut Vm, html: &str) {
    let new = html::parse(html);
    let w = world(vm);
    let to = w.dom.create_fragment();
    w.dom.import(&new, Document::ROOT, to);
    w.note(to, true);
    let scripts: Vec<NodeId> = w.doc().descendants(to).filter(|n| w.doc().tag(*n) == Some("script")).collect();
    w.loader.ordered.extend(scripts);
    if let Err(e) = nodes::insert(vm, Document::ROOT, to, None) {
        report(vm, e);
    }
}

/// `document.write`: right after the running script.
pub fn write(vm: &mut Vm, html: &str) {
    if world(vm).loader.write_at.is_none() && world(vm).ready == Ready::Complete {
        open(vm);
    }
    if let Some(first @ true) = &mut world(vm).loader.open {
        *first = false;
        return write_first(vm, html);
    }
    let w = world(vm);
    let doc = w.dom.doc.clone();
    let at = w.loader.write_at.filter(|n| w.is_connected(*n));
    let parent = at.and_then(|n| doc.parent(n)).or_else(|| doc.find("body"));
    let Some(parent) = parent else { return };
    let f = nodes::parse(vm, parent, html, true);
    let w = world(vm);
    // External scripts written into the page hold up the ones that follow.
    let new: Vec<NodeId> = w.doc().descendants(f).filter(|n| w.doc().tag(*n) == Some("script")).collect();
    w.loader.ordered.extend(new);
    if doc.tag(parent) == Some("head") {
        // The first thing that is to be seen ends the head: from there on
        // everything is at the beginning of the body.
        let is_quiet = |n: &NodeId| match w.doc().tag(*n) {
            Some(t) => matches!(t, "script" | "style" | "link" | "meta" | "title" | "base" | "template" | "noscript"),
            None => w.doc().text(*n).is_none_or(|t| t.trim().is_empty()),
        };
        let shown: Vec<NodeId> = w.doc().children(f).skip_while(is_quiet).collect();
        if let (Some(body), Some(last)) = (doc.find("body"), shown.last().copied()) {
            let after = w.loader.shown.filter(|n| w.doc().parent(*n) == Some(body));
            let before = after.map_or_else(|| w.doc().children(body).next(), |n| w.doc().next(n));
            w.loader.shown = Some(last);
            for n in shown {
                if let Err(e) = nodes::insert(vm, body, n, before) {
                    report(vm, e);
                }
            }
        }
    }
    let w = world(vm);
    let last = w.doc().last_child(f);
    let before = at.and_then(|n| w.doc().next(n));
    if last.is_some() && w.loader.write_at.is_some() {
        w.loader.write_at = last;
    }
    if let Err(e) = nodes::insert(vm, parent, f, before) {
        report(vm, e);
    }
}

fn finished(vm: &mut Vm, n: NodeId, ok: bool) {
    let kind = if ok { "load" } else { "error" };
    if listens(vm, kind) {
        let e = wrap(vm, n);
        fire(vm, &e, kind, &[]);
    }
}

fn log(vm: &mut Vm, text: String) {
    (world(vm).sink)(Output::Log { level: "error".into(), text });
}

fn run_classic(vm: &mut Vm, n: NodeId, code: Loaded, external: bool) {
    let code = match code {
        Ok(c) => c,
        Err(e) => {
            let is_syntax = e.starts_with("SyntaxError");
            if is_syntax {
                let v = vm.syntax_error(e.trim_start_matches("SyntaxError: "));
                report(vm, v);
            } else {
                log(vm, format!("A szkript nem töltődött be: {e}"));
            }
            if external {
                finished(vm, n, is_syntax);
            }
            return;
        }
    };
    let l = &mut world(vm).loader;
    l.codes.push(code.clone());
    let before = (l.current.replace(n), l.write_at.replace(n));
    let result = vm.run_code(&code);
    let l = &mut world(vm).loader;
    (l.current, l.write_at) = before;
    if let Err(e) = result {
        report(vm, e);
    }
    if external {
        finished(vm, n, true);
    }
}

fn run_job(vm: &mut Vm, j: Job) {
    match j.state {
        State::Waiting => {}
        State::Ready(code) => run_classic(vm, j.node, code, j.external),
        State::Module(m) => {
            let ok = m.is_ok();
            match m {
                Ok(m) => {
                    if let Err(e) = vm.run_module(m) {
                        report(vm, e);
                    }
                }
                Err(e) => log(vm, format!("A modul nem töltődött be: {e}")),
            }
            if j.external {
                finished(vm, j.node, ok);
            }
        }
    }
}

pub fn arrived(vm: &mut Vm, ticket: u64, result: Loaded) {
    if let Some(j) = world(vm).loader.job(ticket) {
        j.state = State::Ready(result);
    }
}

/// Runs what is ready, and tells the page how far it is.
pub fn proceed(vm: &mut Vm) {
    let until = Instant::now() + Duration::from_millis(30);
    loop {
        let w = world(vm);
        let l = &mut w.loader;
        let is_ready = |j: &Job| !matches!(j.state, State::Waiting);
        let next = if let Some(i) = l.free.iter().position(is_ready) {
            Some(l.free.remove(i))
        } else if l.queue.front().is_some_and(is_ready) {
            l.queue.pop_front()
        } else if l.queue.is_empty() && l.deferred.front().is_some_and(is_ready) {
            if w.ready == Ready::Loading {
                advance(vm, Ready::Interactive);
            }
            world(vm).loader.deferred.pop_front()
        } else {
            None
        };
        match next {
            Some(j) => vm.enter(|vm| run_job(vm, j)),
            None => break,
        }
        // Let the user see and do something in between.
        if Instant::now() > until {
            return;
        }
    }
    let w = world(vm);
    if !w.loader.queue.is_empty() || !w.loader.deferred.is_empty() || w.loader.open.is_some() {
        return;
    }
    if w.ready == Ready::Loading {
        advance(vm, Ready::Interactive);
    }
    let w = world(vm);
    if !std::mem::replace(&mut w.loader.content_done, true) {
        vm.enter(|vm| hook(vm, "readyChanged", &[text_value("content")]).map(drop)).unwrap_or_default();
    }
    let w = world(vm);
    let l = &w.loader;
    let done = l.queue.is_empty() && l.deferred.is_empty() && l.free.is_empty();
    let calm = l.settled && l.waiting == 0 && w.loading_images == 0;
    if w.ready == Ready::Interactive && done && (calm || w.started.elapsed() > PATIENCE) {
        advance(vm, Ready::Complete);
        super::frames::inner_finished(vm);
        (world(vm).sink)(Output::Loaded);
    }
}

fn advance(vm: &mut Vm, to: Ready) {
    world(vm).ready = to;
    if to == Ready::Complete
        && let Ok(mut l) = world(vm).page.preloaded.lock()
    {
        l.clear();
    }
    if to == Ready::Interactive {
        let doc = world(vm).doc();
        let is_film = |n: &NodeId| matches!(doc.tag(*n), Some("video" | "audio"));
        let films: Vec<NodeId> = doc.deep(Document::ROOT).into_iter().filter(is_film).collect();
        let marquees: Vec<NodeId> =
            doc.descendants(Document::ROOT).filter(|n| doc.tag(*n) == Some("marquee")).collect();
        vm.enter(|vm| {
            films.into_iter().for_each(|n| super::nodes::media_changed(vm, n, "in"));
            for n in marquees {
                let e = wrap(vm, n);
                let _ = hook(vm, "marquee", &[e]);
            }
        });
    }
    let name = if to == Ready::Complete { "complete" } else { "interactive" };
    vm.enter(|vm| hook(vm, "readyChanged", &[text_value(name)]).map(drop)).unwrap_or_default();
    if to == Ready::Complete
        && let Some(kept) = world(vm).thaw.take()
    {
        vm.enter(|vm| hook(vm, "thaw", &[text_value(&kept)]).map(drop)).unwrap_or_default();
    }
}

impl World {
    /// When to look at the state of loading again without being asked.
    pub fn patience(&self) -> Option<Instant> {
        if self.worker || self.ended {
            return None;
        }
        let l = &self.loader;
        let idle = l.queue.is_empty() && l.deferred.is_empty() && l.open.is_none();
        let calm = l.settled && l.waiting == 0 && self.loading_images == 0;
        // `proceed` may have stopped to let the user in.
        let next = match self.ready {
            Ready::Loading => idle,
            Ready::Interactive => idle && l.free.is_empty() && calm,
            Ready::Complete => false,
        };
        if l.has_work() || next {
            return Some(Instant::now());
        }
        (self.ready == Ready::Interactive).then(|| self.started + PATIENCE + Duration::from_millis(5))
    }
}

// ---- Modules ----

/// `trusted`: the page itself has asked for it.
fn request_module(w: &mut World, url: &str, trusted: bool) {
    if w.loader.modules.contains_key(url) {
        return;
    }
    w.loader.modules.insert(url.into(), Module::Loading);
    let (address, kind) = request_parts(url);
    let json = kind == Some("json");
    if kind.is_some() && !json {
        w.loader.modules.insert(url.into(), Module::Failed("unknown type of module".into()));
        return;
    }
    let Ok(u) = Url::parse(address) else { return };
    if !trusted && !w.page.rules.allows_import(&u) {
        let result = Err(format!("{u}: a lap szabályai nem engedik"));
        let _ = w.inbox.send(Msg::Module { url: url.into(), result });
        return;
    }
    if u.scheme() == "blob" && !json {
        let result = own_file(w, &u, true);
        let _ = w.inbox.send(Msg::Module { url: url.into(), result });
        return;
    }
    let (engine, site, page, name) = (w.engine.clone(), w.page.site.clone(), w.url.clone(), url.to_string());
    w.background(move |tx| {
        let result = fetch_code(&engine, &site, &page, &u, true, json);
        let _ = tx.send(Msg::Module { url: name, result });
    });
}

/// The address that a name in an `import` means.
fn module_url(w: &World, name: &str, from: &str) -> Option<String> {
    let (name, kind) = request_parts(name);
    let url = plain_module_url(w, name, request_parts(from).0)?;
    Some(kind.map_or(url.clone(), |k| format!("{url}\0{k}")))
}

fn plain_module_url(w: &World, name: &str, from: &str) -> Option<String> {
    for (k, v) in &w.loader.imports {
        if k == name {
            return Some(v.clone());
        }
        if k.ends_with('/')
            && let Some(rest) = name.strip_prefix(&**k)
        {
            return Url::parse(v).ok()?.join(rest).ok().map(Into::into);
        }
    }
    let u = if name.starts_with(['/', '.']) { Url::parse(from).ok()?.join(name) } else { Url::parse(name) }.ok()?;
    let page = &w.url;
    resolve(&u, page, u.as_str()).map(Into::into)
}

pub fn module_arrived(vm: &mut Vm, url: String, result: Loaded) {
    let added = match result {
        Ok(code) => {
            world(vm).loader.codes.push(code.clone());
            let is_data = request_parts(&url).1.is_some();
            let text = code.source.text();
            let added = |vm: &mut Vm| {
                if is_data {
                    return vm.add_json_module(&url, &text).map(|m| (m, Vec::new()));
                }
                vm.add_module_code(&url, &code)
            };
            vm.enter(|vm| match added(vm) {
                Ok((id, names)) => {
                    let mut needs = Vec::new();
                    for n in names {
                        let w = world(vm);
                        if let Some(u) = module_url(w, &n, &url) {
                            request_module(w, &u, false);
                            vm.modules[id as usize].requests.insert(n, u.clone());
                            needs.push(u);
                        }
                    }
                    Module::Added(id, needs)
                }
                Err(e) => Module::Failed(vm.display(&e)),
            })
        }
        Err(e) => Module::Failed(e),
    };
    world(vm).loader.modules.insert(url, added);
    let roots = std::mem::take(&mut world(vm).loader.roots);
    for (url, then) in roots {
        match is_complete(&world(vm).loader, &url) {
            None => world(vm).loader.roots.push((url, then)),
            Some(r) => match then {
                Then::Run(ticket) => {
                    if let Some(j) = world(vm).loader.job(ticket) {
                        j.state = State::Module(r);
                    }
                }
                Then::Import(held) => {
                    let p = vm.held.get(held).cloned().flatten();
                    let Some(Value::Obj(p)) = p else { continue };
                    vm.enter(|vm| match r {
                        Ok(m) => vm.finish_import(m, p),
                        Err(e) => {
                            let e = vm.type_error(&format!("Failed to fetch dynamically imported module: {e}"));
                            vm.reject_promise(p, e);
                        }
                    });
                    vm.release(held);
                }
            },
        }
    }
}

/// Whether a module and all it needs arrived, or cannot.
fn is_complete(l: &Loader, url: &str) -> Option<Result<u32, String>> {
    let (mut todo, mut seen) = (vec![url], HashSet::default());
    let mut id = None;
    while let Some(u) = todo.pop() {
        if !seen.insert(u) {
            continue;
        }
        match l.modules.get(u)? {
            Module::Loading => return None,
            Module::Failed(e) => return Some(Err(e.clone())),
            Module::Added(i, needs) => {
                id = id.or(Some(*i));
                todo.extend(needs.iter().map(String::as_str));
            }
        }
    }
    id.map(Ok)
}

/// `import()` in a script.
pub fn import(vm: &mut Vm, name: String, from: Option<u32>, promise: Obj) {
    let from = from.map(|m| vm.modules[m as usize].url.clone());
    let w = world(vm);
    let from = from.unwrap_or_else(|| w.base().into());
    let Some(url) = module_url(w, &name, &from) else {
        let e = vm.type_error(&format!("Failed to resolve module specifier '{name}'"));
        vm.reject_promise(promise, e);
        return;
    };
    let held = vm.hold(Value::Obj(promise));
    let w = world(vm);
    w.loader.roots.push((url.clone(), Then::Import(held)));
    if w.loader.modules.contains_key(&url) {
        // Perhaps everything is there; look at it when the script is done.
        let done = matches!(is_complete(&w.loader, &url), Some(Ok(_)));
        if done {
            w.loader.roots.pop();
            if let Some(Ok(m)) = is_complete(&w.loader, &url) {
                vm.release(held);
                vm.finish_import(m, promise);
            }
        }
    } else {
        request_module(w, &url, false);
    }
}
