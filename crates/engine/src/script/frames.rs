//! Pages inside of pages.
//!
//! A frame with a page of the same origin runs on the same thread: a script
//! may reach into it, so both share one heap, and the page in the frame is
//! another world there (see `Vm::in_realm`) with its own [`World`]. A page of
//! any other origin is not here at all. The browser runs it elsewhere, in the
//! process of its own site, and lays its picture over this one. All that is
//! left here is an object that can send messages.

use super::nodes::{arg_text, node_of, text_value, wrap};
use super::worker::Parcel;
use super::{Inbox, Input, Msg, Output, Setup, World, fire, hook, load, report, world, world_ref};
use crate::STACK_SIZE;
use crate::dom::{Document, NodeId};
use crate::frame::{Shown, Surface};
use crate::image::ImageData;
use crate::net::Response;
use crate::page::{self, Navigation, Page};
use crate::rules::{Asker, What};
use crate::state::Drawing;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::{Obj, Value};
use fastshark_js::vm::{Call, Vm};
use std::sync::Arc;
use url::Url;

const NOTHING: Res = Ok(Value::Undefined);
/// Frames within frames.
const MAX_DEPTH: usize = 12;
/// Frames of one page.
const MAX_FRAMES: usize = 500;

/// Which window of a tab: the number that the browser knows a document by,
/// and that of a frame inside of it which lives on the same thread, or 0.
pub type Address = (u64, u64);

/// What the page in a frame is allowed to do less than others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// It counts as from nowhere.
    pub alone: bool,
    pub no_scripts: bool,
    /// Without a click it must not lead the whole tab elsewhere.
    pub no_top: bool,
}

/// A frame that asks for a page.
#[derive(Clone, Debug)]
pub struct Wish {
    pub number: u64,
    /// Tells apart what was asked for one after the other.
    pub load: u64,
    pub to: Navigation,
    /// The page itself, from `srcdoc`.
    pub text: Option<String>,
    /// `window.name`
    pub name: String,
    pub limits: Limits,
    pub size: (f32, f32),
}

#[derive(Clone, Debug)]
pub enum Answer {
    /// The page has the same origin, so it belongs here.
    Here(Box<Response>),
    /// It runs elsewhere, under this number.
    There(u64),
    /// It has finished loading there.
    Loaded,
    Failed,
}

/// The windows around a page that the browser has put into a frame: from the
/// inside out, with their origins.
#[derive(Clone, Debug, Default)]
pub struct Around {
    pub own: u64,
    pub outer: Vec<(u64, String)>,
    pub name: String,
    /// It counts as from nowhere.
    pub alone: bool,
}

/// Windows that a page has opened have their number and this, everywhere in
/// place of the number of a document. The browser knows which are meant.
pub const POPUP: u64 = 1 << 48;
/// The tab that the page has opened last.
pub const NEWEST: u64 = POPUP;

/// The window that has opened this one.
#[derive(Clone, Debug, Default)]
pub struct Opener {
    pub window: Address,
    /// Its address, if the page may know it.
    pub url: Option<String>,
    /// The name that it gave to this window.
    pub name: String,
}

enum Inner {
    Nothing,
    Local(u32),
    Remote(u64),
}

/// What an `<iframe>` shows.
pub struct Frame {
    number: u64,
    inner: Inner,
    /// What scripts have as its window. Stays the same whatever it shows.
    window: Option<Obj>,
    /// The page that is on its way.
    load: u64,
    /// The page around waits for it with its own `load` event.
    counted: bool,
    /// Loads once it comes near.
    lazy: bool,
    pub surface: Arc<Surface>,
    size: (f32, f32),
}

/// Where a page in a frame belongs.
#[derive(Clone, Copy)]
pub struct Above {
    pub realm: u32,
    pub node: NodeId,
    pub depth: usize,
}

impl World {
    /// The frames of the page in the order of the document.
    fn frame_nodes(&self) -> Vec<NodeId> {
        if self.frames.is_empty() {
            return Vec::new();
        }
        self.doc().deep(Document::ROOT).into_iter().filter(|n| self.frames.contains_key(n)).collect()
    }

    fn frame_limits(&self, node: NodeId) -> Limits {
        let Some(all) = self.doc().attr(node, "sandbox") else { return Limits::default() };
        let has = |name: &str| all.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case(name));
        Limits {
            alone: !has("allow-same-origin"),
            no_scripts: !has("allow-scripts"),
            no_top: !has("allow-top-navigation"),
        }
    }

    pub fn trace_frames(&self, m: &mut fastshark_js::heap::Marker) {
        self.frames.values().filter_map(|f| f.window).for_each(|o| m.object(o));
    }
}

/// All worlds with a page that still goes on, the main one first.
pub fn open_worlds(vm: &Vm) -> Vec<u32> {
    let now = vm.realm();
    if vm.realms() <= 1 {
        return vec![now];
    }
    (0..vm.realms()).filter(|r| !vm.is_closed(*r) && vm.host_of(*r).is_some()).collect()
}

fn world_at(vm: &Vm, realm: u32) -> Option<&World> {
    vm.host_of(realm)?.downcast_ref()
}

/// The world with this number, see `World::number`.
pub fn world_by_number(vm: &Vm, number: u64) -> Option<u32> {
    if world_ref(vm).is_some_and(|w| w.number == number) {
        return Some(vm.realm());
    }
    open_worlds(vm).into_iter().find(|r| world_at(vm, *r).is_some_and(|w| w.number == number))
}

/// The world and the element of the frame with this number.
fn frame_by_number(vm: &Vm, number: u64) -> Option<(u32, NodeId)> {
    open_worlds(vm).into_iter().find_map(|r| {
        let w = world_at(vm, r)?;
        w.frames.iter().find(|(_, f)| f.number == number).map(|(n, _)| (r, *n))
    })
}

/// The world of the page in the frame with this number.
pub fn inside(vm: &Vm, number: u64) -> Option<u32> {
    let (realm, node) = frame_by_number(vm, number)?;
    match world_at(vm, realm)?.frames.get(&node)?.inner {
        Inner::Local(r) => Some(r),
        _ => None,
    }
}

/// The element of a frame of this page.
pub fn element(vm: &mut Vm, number: u64) -> Option<NodeId> {
    world(vm).frames.iter().find(|(_, f)| f.number == number).map(|(n, _)| *n)
}

/// Lets the page around wait for this frame, or no longer.
fn count(w: &mut World, node: NodeId, on: bool) {
    let waits = w.ready != load::Ready::Complete;
    let Some(f) = w.frames.get_mut(&node) else { return };
    if on && waits && !f.counted {
        f.counted = true;
        w.loader.waiting += 1;
    } else if !on && std::mem::take(&mut f.counted) {
        w.loader.waiting -= 1;
    }
}

/// An `<iframe>` came into the page.
pub fn connected(vm: &mut Vm, node: NodeId) {
    let w = world(vm);
    let inside = w.frames.contains_key(&node) || w.worker || w.frames.len() >= MAX_FRAMES;
    if inside || w.above.is_some_and(|a| a.depth >= MAX_DEPTH) {
        return;
    }
    let number = super::worker::next_id();
    let surface = Arc::new(Surface::new(number));
    let picture = Drawing(Arc::new(ImageData::frame(surface.clone())));
    Arc::make_mut(&mut w.session.state).drawings.insert(node, picture);
    // The layout has to know about it.
    w.touched.insert(node);
    (w.view, w.boxes, w.shown) = (None, None, false);
    let lazy = w.doc().attr(node, "loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy"));
    let inner = Inner::Nothing;
    let f = Frame { number, inner, window: None, load: 0, counted: false, lazy, surface, size: (0.0, 0.0) };
    w.frames.insert(node, f);
    if lazy && w.doc().attr(node, "srcdoc").is_none() && !address(w, node).is_empty() {
        // `fit` looks after it.
        w.wants_frame = true;
        return;
    }
    begin(vm, node, true);
}

fn address(w: &World, node: NodeId) -> String {
    w.doc().attr(node, "src").unwrap_or_default().trim().to_string()
}

/// Shows what the attributes say. `new`: the element has just appeared.
fn begin(vm: &mut Vm, node: NodeId, new: bool) {
    let w = world(vm);
    let limits = w.frame_limits(node);
    if let Some(text) = w.doc().attr(node, "srcdoc").map(str::to_string) {
        let mut to = Navigation::from(w.url.clone());
        to.referrer = Some(w.url.clone());
        if limits.alone {
            return ask(vm, node, to, Some(text));
        }
        let (engine, url, rules) = (w.engine.clone(), w.url.clone(), w.page.rules.handed_on().into());
        return prepare(vm, node, move || page::with_rules(&engine, &url, &text, rules), Some("about:srcdoc"));
    }
    let src = address(w, node);
    let known = Url::parse(&src).ok();
    if src.is_empty() || known.as_ref().is_some_and(|u| u.scheme() == "about") {
        // An empty page is there at once, and says so.
        if !new {
            blank(vm, node);
        }
        return finished(vm, node);
    }
    if known.is_some_and(|u| u.scheme() == "javascript") {
        blank(vm, node);
        if let Some(Inner::Local(r)) = world(vm).frames.get(&node).map(|f| &f.inner) {
            let code = String::from_utf8_lossy(&crate::net::percent_decode(&src[11..])).into_owned();
            let r = *r;
            if !world(vm).page.rules.allows_text(What::Script, Asker { place: None, written: true }, &src) {
                return finished(vm, node);
            }
            vm.in_realm(r, |vm| {
                if let Err(e) = vm.enter(|vm| vm.run_script("javascript:", &code)) {
                    vm.enter(|vm| report(vm, e));
                }
            });
        }
        return finished(vm, node);
    }
    let base = w.base();
    let Some(url) = page::resolve_place(&base, &w.url, &src) else { return finished(vm, node) };
    let to = Navigation { referrer: Some(w.url.clone()), ..url.into() };
    go(vm, node, to);
}

/// An attribute of a frame has another value.
pub fn attribute(vm: &mut Vm, node: NodeId, name: &str) {
    let w = world(vm);
    let has_text = w.doc().attr(node, "srcdoc").is_some();
    if !w.frames.contains_key(&node) || !(name == "srcdoc" || name == "src" && !has_text) {
        return;
    }
    if let Some(f) = w.frames.get_mut(&node) {
        f.lazy = false;
    }
    begin(vm, node, false);
}

/// Loads a page into a frame.
pub fn go(vm: &mut Vm, node: NodeId, to: Navigation) {
    // A page must not contain itself for ever.
    let same = |a: &Url, b: &Url| a[..url::Position::AfterQuery] == b[..url::Position::AfterQuery];
    let (mut realm, mut seen) = (Some(vm.realm()), 0);
    while let Some(w) = realm.and_then(|r| world_at(vm, r)) {
        seen += usize::from(same(&w.url, &to.url) && w.alias.is_none());
        realm = w.above.map(|a| a.realm);
    }
    if seen > 1 || !matches!(to.url.scheme(), "http" | "https" | "file" | "data" | "blob") {
        return finished(vm, node);
    }
    let w = world(vm);
    let who = Asker { place: Some((&w.dom.doc, node)), written: false };
    if !w.page.rules.allows_for(What::Frame, who, &to.url) {
        blank(vm, node);
        return finished(vm, node);
    }
    if to.url.scheme() == "blob" {
        // Only this page knows the file.
        let Some((kind, bytes)) = w.file(&to.url) else { return finished(vm, node) };
        let r = page::made(to.url.clone(), &kind, bytes);
        let (engine, url, rules) = (w.engine.clone(), w.url.clone(), w.page.rules.handed_on().into());
        let text = move || page::open_at(&engine, r, &url, rules);
        return prepare(vm, node, text, None);
    }
    ask(vm, node, to, None);
}

/// Asks the browser for the page. Only it knows whose the page is.
fn ask(vm: &mut Vm, node: NodeId, to: Navigation, text: Option<String>) {
    let w = world(vm);
    let text = text.map(|t| w.page.rules.to_html() + &t);
    let (load, limits) = (w.id(), w.frame_limits(node));
    let name = w.doc().attr(node, "name").unwrap_or_default().to_string();
    let Some(f) = w.frames.get_mut(&node) else { return };
    f.load = load;
    let (number, size) = (f.number, f.size);
    count(w, node, true);
    let own_origin = !limits.alone && to.post.is_none() && text.is_none() && to.url.origin() == w.url.origin();
    let served = own_origin && w.engine.services.expects(&w.engine, &to.url);
    if w.engine.net.remote.is_some() {
        let wish = Wish { number, load, to, text, name, limits, size };
        if !served {
            return (w.sink)(Output::Frame(Box::new(wish)));
        }
        let (engine, sink) = (w.engine.clone(), w.sink.clone());
        return w.background(move |tx| match engine.services.open(&engine, &wish.to.url) {
            Some(f) => {
                let answer = Answer::Here(crate::services::document(&wish.to.url, f).into());
                let _ = tx.send(Msg::Input(Input::Framed(number, load, answer)));
            }
            None => sink(Output::Frame(Box::new(wish))),
        });
    }
    // Without a browser there are only pages of the same origin.
    let (engine, own) = (w.engine.clone(), w.url.clone());
    w.background(move |tx| {
        let own = |u: &Url| u.origin() == own.origin() && !limits.alone;
        let first = if served { engine.services.open(&engine, &to.url) } else { None };
        let answer = match first {
            Some(f) => Some(crate::services::document(&to.url, f)),
            None => page::request(&engine.net, &to).ok().filter(|r| own(&r.url)),
        };
        let _ =
            tx.send(Msg::Input(Input::Framed(number, load, answer.map_or(Answer::Failed, |r| Answer::Here(r.into())))));
    });
}

/// Makes a page in the background and shows it.
fn prepare(vm: &mut Vm, node: NodeId, make: impl FnOnce() -> Arc<Page> + Send + 'static, alias: Option<&'static str>) {
    let w = world(vm);
    let load = w.id();
    let Some(f) = w.frames.get_mut(&node) else { return };
    f.load = load;
    let number = f.number;
    count(w, node, true);
    w.background(move |tx| {
        let _ = tx.send(Msg::Framed { number, load, page: make(), alias });
    });
}

/// The browser has an answer to a [`Wish`].
pub fn answered(vm: &mut Vm, number: u64, load: u64, answer: Answer) {
    let Some((realm, node)) = frame_by_number(vm, number) else { return };
    vm.in_realm(realm, |vm| {
        let w = world(vm);
        let engine = w.engine.clone();
        let Some(f) = w.frames.get_mut(&node).filter(|f| f.load == load) else { return };
        match answer {
            Answer::Here(r) => {
                let make = move || {
                    let url = r.url.clone();
                    page::open(&engine, *r).unwrap_or_else(|e| page::error_page(&engine, &url, &e.to_string()))
                };
                prepare(vm, node, make, None);
            }
            Answer::There(id) => {
                f.surface.show(Shown::Remote(id, false));
                close(vm, node);
                let window = world(vm).frames.get(&node).and_then(|f| f.window);
                let args = [Value::Num(id as f64), Value::Num(number as f64)];
                let new = vm.enter(|vm| hook(vm, "remote", &args));
                if let Some(f) = world(vm).frames.get_mut(&node) {
                    f.inner = Inner::Remote(id);
                    let new = new.ok().and_then(|v| v.as_obj());
                    if let (Some(o), Some(new)) = (window, new) {
                        // Whoever has the window goes on having it.
                        vm.replace(o, new);
                        let args = [Value::Num(id as f64), Value::Null, Value::Obj(o)];
                        let _ = vm.enter(|vm| hook(vm, "remote", &args));
                    } else {
                        f.window = new;
                    }
                }
                repaint(vm);
            }
            Answer::Loaded | Answer::Failed => finished(vm, node),
        }
    });
}

/// The page of another process in the frame with this number lets what is
/// below shine through, or not.
pub fn set_clear(vm: &mut Vm, number: u64, clear: bool) {
    let Some((realm, node)) = frame_by_number(vm, number) else { return };
    vm.in_realm(realm, |vm| {
        if let Some(f) = world(vm).frames.get(&node)
            && let Inner::Remote(id) = f.inner
        {
            f.surface.show(Shown::Remote(id, clear));
            repaint(vm);
        }
    });
}

/// A page is ready to be shown.
pub fn arrived(vm: &mut Vm, number: u64, load: u64, page: Arc<Page>, alias: Option<&'static str>) {
    let Some((realm, node)) = frame_by_number(vm, number) else { return };
    vm.in_realm(realm, |vm| {
        if world(vm).frames.get(&node).is_some_and(|f| f.load == load) {
            fit(vm);
            show(vm, node, page, alias);
        }
    });
}

/// An empty page, which a script may fill.
fn blank(vm: &mut Vm, node: NodeId) {
    let w = world(vm);
    let page = page::with_rules(&w.engine, &w.url, "", w.page.rules.handed_on().into());
    show(vm, node, page, Some("about:blank"));
}

/// Ends the page in a frame.
fn close(vm: &mut Vm, node: NodeId) {
    let Some(f) = world(vm).frames.get_mut(&node) else { return };
    let Inner::Local(realm) = std::mem::replace(&mut f.inner, Inner::Nothing) else { return };
    end(vm, realm);
}

/// Nothing goes on in this world any more. Scripts may still have parts of it.
fn end(vm: &mut Vm, realm: u32) {
    vm.in_realm(realm, |vm| {
        if vm.is_closed(realm) {
            return;
        }
        if world(vm).listened.iter().any(|l| matches!(l.as_str(), "unload" | "pagehide" | "pageswap")) {
            let swaps = Value::Bool(world(vm).listened.contains("pageswap"));
            let _ = vm.enter(|vm| hook(vm, "leaves", &[swaps]));
        }
        let inner: Vec<u32> = world(vm)
            .frames
            .values()
            .filter_map(|f| if let Inner::Local(r) = f.inner { Some(r) } else { None })
            .collect();
        inner.into_iter().for_each(|r| end(vm, r));
        let w = world(vm);
        for id in w.timers.keys().copied().collect::<Vec<_>>() {
            super::clear_timer(vm, id);
        }
        let w = world(vm);
        let asked = std::mem::take(&mut w.requests);
        let held: Vec<usize> =
            std::mem::take(&mut w.tasks).into_iter().chain(asked.values().map(|a| a.callback)).collect();
        // This also stops them.
        drop(asked);
        held.into_iter().for_each(|t| vm.release(t));
        let w = world(vm);
        w.give_up();
        (w.sink)(Output::Ended);
        vm.close_realm(realm);
    });
}

impl World {
    /// Lets go of all that is only needed while the page is shown.
    fn give_up(&mut self) {
        (self.workers, self.sockets) = Default::default();
        (self.styles, self.view, self.boxes, self.last) = (None, None, None, None);
        self.films.clear();
        self.sounds = Default::default();
        self.canvases.clear();
        self.contexts.clear();
        self.kept = Default::default();
        self.engine.services.leave(&self.engine, self.number, &self.url);
        self.visible = false;
        self.ended = true;
    }
}

/// Puts a page into a frame. What was there ends.
fn show(vm: &mut Vm, node: NodeId, page: Arc<Page>, alias: Option<&'static str>) {
    close(vm, node);
    let around = vm.realm();
    let w = world(vm);
    let name = w.doc().attr(node, "name").unwrap_or_default().to_string();
    let depth = w.above.map_or(0, |a| a.depth) + 1;
    let (visible, up) = (w.visible, w.sink.clone());
    let Some(f) = w.frames.get_mut(&node) else { return };
    let (surface, window, size) = (f.surface.clone(), f.window, f.size);
    let below = surface.clone();
    let viewport = crate::Viewport { width: size.0, height: size.1 };
    let url = if alias.is_some() { w.url.clone() } else { page.url.clone() };
    let setup = Setup {
        tab: w.tab,
        viewport,
        scale: w.scale,
        visible,
        url,
        referrer: Some(w.url.clone()),
        history: w.history.into(),
        storage: w.storage.clone(),
        verify: w.verify,
        worker: None,
        files: w.files.clone(),
        kept: None,
        around: None,
        opener: None,
    };
    let sink: super::Sink = Arc::new(move |o| up(Output::Inner(below.clone(), Box::new(o))));
    let engine = w.engine.clone();
    let inbox = Inbox { to: w.inbox.to.clone(), world: super::worker::next_id() };
    let above = Above { realm: around, node, depth };
    let realm = vm.new_realm();
    if let Some(o) = window {
        vm.move_into(realm, o);
    }
    let window = vm.global_of(realm);
    if let Some(f) = world(vm).frames.get_mut(&node) {
        (f.inner, f.window) = (Inner::Local(realm), window);
    }
    surface.show(Shown::Nothing);
    vm.in_realm(realm, |vm| {
        let tx = inbox.clone();
        super::set_up(vm, engine.clone(), page.clone(), &setup, sink, inbox);
        let w = world(vm);
        (w.above, w.alias) = (Some(above), alias);
        w.focused = (false, false);
        // Nobody has seen anything of it so far.
        w.shown = false;
        if !super::run_prelude(vm, None) {
            return;
        }
        let _ = vm.enter(|vm| hook(vm, "framed", &[text_value(&name)]));
        load::begin(vm);
        let empty = alias == Some("about:blank");
        if empty {
            // There is nothing to wait for.
            world(vm).loader.settled = true;
            load::proceed(vm);
            return;
        }
        let work = move || {
            page.load_resources(&engine, viewport, &Default::default(), || {});
            let _ = tx.send(Msg::Input(Input::Resources));
            let _ = tx.send(Msg::Input(Input::Settled));
        };
        let _ = std::thread::Builder::new().name("frame".into()).stack_size(STACK_SIZE).spawn(work);
    });
    repaint(vm);
}

fn repaint(vm: &mut Vm) {
    (world(vm).sink)(Output::Repaint);
}

/// The page in a frame has finished loading.
fn finished(vm: &mut Vm, node: NodeId) {
    if super::listens(vm, "load") {
        vm.enter(|vm| {
            let e = wrap(vm, node);
            fire(vm, &e, "load", &[]);
        });
    }
    count(world(vm), node, false);
}

/// The same, said by the page inside.
pub fn inner_finished(vm: &mut Vm) {
    let Some(a) = world(vm).above else { return };
    if world(vm).alias == Some("about:blank") && !std::mem::take(&mut world(vm).loader.written) {
        return;
    }
    vm.in_realm(a.realm, |vm| finished(vm, a.node));
}

/// An `<iframe>` left the page.
pub fn disconnected(vm: &mut Vm, node: NodeId) {
    if !world(vm).frames.contains_key(&node) {
        return;
    }
    close(vm, node);
    let w = world(vm);
    count(w, node, false);
    if let Some(f) = w.frames.remove(&node) {
        f.surface.show(Shown::Nothing);
        (w.sink)(Output::FrameGone(f.number));
    }
    Arc::make_mut(&mut w.session.state).drawings.remove(&node);
}

/// Tells the pages inside how much room they have. Lazy ones load when they
/// come near.
pub fn fit(vm: &mut Vm) {
    let w = world(vm);
    if w.frames.is_empty() {
        return;
    }
    w.view();
    let (scale, height) = (w.scale, w.viewport.height);
    let mut near = Vec::new();
    let mut new = Vec::new();
    let all: Vec<NodeId> = w.frames.keys().copied().collect();
    for node in all {
        let Some(a) = w.measure(node) else { continue };
        let ([l, t, r, b], [pl, pt, pr, pb]) = (a.borders, a.padding);
        let (width, tall) = ((a.w - l - r - pl - pr).max(0.0), (a.h - t - b - pt - pb).max(0.0));
        let y = a.rect[1];
        let Some(f) = w.frames.get_mut(&node) else { continue };
        if f.lazy && y < height + 1250.0 && y + tall > -1250.0 {
            f.lazy = false;
            near.push(node);
        }
        if f.size != (width, tall) {
            f.size = (width, tall);
            match f.inner {
                Inner::Local(r) => new.push((r, crate::Viewport { width, height: tall })),
                _ => (w.sink)(Output::FrameSize(f.number, width, tall)),
            }
        }
    }
    for (r, v) in new {
        vm.in_realm(r, |vm| {
            let w = world(vm);
            // The first size is no change.
            w.resized |= w.viewport.width != 0.0;
            (w.viewport, w.scale) = (v, scale);
            w.state_changed();
        });
    }
    near.into_iter().for_each(|n| begin(vm, n, true));
}

/// Makes sure that a page in a frame knows its size.
fn sync(vm: &mut Vm) {
    let Some(a) = world(vm).above else { return };
    vm.in_realm(a.realm, |vm| {
        sync(vm);
        let w = world(vm);
        let known = w.frames.get(&a.node).is_some_and(|f| f.size.0 != 0.0);
        if !known || w.changed || w.sheets_changed || w.view.is_none() {
            fit(vm);
        }
    });
}

/// The page in use, of which somebody wants to know a size.
pub(crate) fn laid_out(vm: &mut Vm) -> &mut World {
    if world(vm).above.is_some() {
        sync(vm);
    }
    world(vm)
}

/// Passes on what concerns all pages of the tab.
pub fn spread(vm: &mut Vm, i: &Input) {
    let all: Vec<u32> =
        world(vm).frames.values().filter_map(|f| if let Inner::Local(r) = f.inner { Some(r) } else { None }).collect();
    for r in all {
        vm.in_realm(r, |vm| super::receive(vm, Msg::Input(i.clone())));
    }
}

/// Where a page in a frame wants to go instead of this one. Returns false if
/// it is in none here.
pub fn go_instead(vm: &mut Vm, to: Navigation) -> bool {
    let Some(a) = world(vm).above else { return false };
    vm.in_realm(a.realm, |vm| go(vm, a.node, to));
    true
}

/// Leads the window around the one in use elsewhere, or the outermost.
pub fn go_outside(vm: &mut Vm, to: Navigation, top: bool) {
    let mut realm = vm.realm();
    while let Some(a) = world_at(vm, realm).and_then(|w| w.above) {
        realm = a.realm;
        if !top {
            break;
        }
    }
    let moved = realm != vm.realm();
    vm.in_realm(realm, |vm| {
        if moved && !top && go_instead(vm, to.clone()) {
            return;
        }
        let w = world(vm);
        let outer = w.around.as_ref().and_then(|a| if top { a.outer.last() } else { a.outer.first() });
        match outer {
            Some((id, _)) if top || !moved => (w.sink)(Output::Lead(*id, to)),
            _ => (w.sink)(Output::Navigate { to, replace: false, new_tab: false }),
        }
    });
}

// ---- What scripts see ----

fn frame_at(vm: &mut Vm, c: Call) -> Option<NodeId> {
    let node = node_of(vm, &vm.arg(c, 0))?;
    world(vm).frames.contains_key(&node).then_some(node)
}

/// The window of a frame.
fn window_of(vm: &mut Vm, node: NodeId) -> Value {
    if world(vm).frames.get(&node).is_some_and(|f| f.window.is_none() && matches!(f.inner, Inner::Nothing)) {
        blank(vm, node);
    }
    world(vm).frames.get(&node).and_then(|f| f.window).map_or(Value::Null, Value::Obj)
}

fn frame_window(vm: &mut Vm, c: Call) -> Res {
    Ok(frame_at(vm, c).map_or(Value::Null, |n| window_of(vm, n)))
}

fn frame_document(vm: &mut Vm, c: Call) -> Res {
    let Some(node) = frame_at(vm, c) else { return Ok(Value::Null) };
    window_of(vm, node);
    let Some(Inner::Local(r)) = world(vm).frames.get(&node).map(|f| &f.inner) else { return Ok(Value::Null) };
    let r = *r;
    Ok(vm.in_realm(r, |vm| wrap(vm, Document::ROOT)))
}

/// The number of frames, or the window of one by its place or name.
fn frame_list(vm: &mut Vm, c: Call) -> Res {
    let all = world(vm).frame_nodes();
    let found = match vm.arg(c, 0) {
        Value::Undefined => return Ok(Value::Num(all.len() as f64)),
        Value::Num(n) => all.get(n as usize).copied(),
        name => {
            let name = vm.to_str(&name)?.to_text();
            all.into_iter().find(|n| world(vm).doc().attr(*n, "name") == Some(&name))
        }
    };
    Ok(found.map_or(Value::Undefined, |n| window_of(vm, n)))
}

/// The frame that is meant by `window[…]`.
pub fn by_key(vm: &mut Vm, index: Option<u32>, name: &str) -> Option<Value> {
    if world(vm).frames.is_empty() {
        return None;
    }
    let all = world(vm).frame_nodes();
    let node = match index {
        Some(i) => *all.get(i as usize)?,
        None => all.into_iter().find(|n| world(vm).doc().attr(*n, "name") == Some(name))?,
    };
    Some(window_of(vm, node))
}

/// The window around this one, the outermost, and the element of the frame;
/// each `null` if there is none here.
fn frame_above(vm: &mut Vm, _: Call) -> Res {
    let Some(a) = world(vm).above else { return Ok(Value::Null) };
    let parent = vm.global_of(a.realm).map_or(Value::Null, Value::Obj);
    let mut top = a.realm;
    while let Some(up) = world_at(vm, top).and_then(|w| w.above) {
        top = up.realm;
    }
    let top = vm.global_of(top).map_or(Value::Null, Value::Obj);
    let element = vm.in_realm(a.realm, |vm| wrap(vm, a.node));
    Ok(Value::Obj(vm.new_array(vec![parent, top, element])))
}

/// The windows around the main page: number and origin of each, from the
/// inside out.
fn frame_around(vm: &mut Vm, _: Call) -> Res {
    let all = world(vm).around.clone().unwrap_or_default();
    let items =
        all.outer.iter().flat_map(|(id, origin)| [Value::Num(*id as f64), text_value(origin)]).collect::<Vec<_>>();
    Ok(Value::Obj(vm.new_array(items)))
}

/// The window whose script called this function, its origin, and what makes a
/// message there.
fn frame_caller(vm: &mut Vm, _: Call) -> Res {
    let realm = vm.caller();
    let origin = world_at(vm, realm).map(|w| w.origin()).unwrap_or_default();
    let window = vm.global_of(realm).map_or(Value::Null, Value::Obj);
    // Its own objects are only known there.
    let pack = match world_at(vm, realm).map(|w| w.dollar) {
        Some(dollar) => {
            let key = vm.heap.key("packed");
            vm.get(dollar, key)?
        }
        None => Value::Undefined,
    };
    Ok(Value::Obj(vm.new_array(vec![window, text_value(&origin), pack])))
}

impl World {
    /// The origin as others see it.
    fn origin(&self) -> String {
        match &self.around {
            Some(a) if a.alone => "null".into(),
            _ => self.url.origin().ascii_serialization(),
        }
    }

    /// The number of its frame, or 0 for the main page.
    pub fn number_for_others(&self) -> u64 {
        if self.above.is_some() { self.number } else { 0 }
    }
}

/// The origin of the page, which one without an address has as well.
fn frame_origin(vm: &mut Vm, _: Call) -> Res {
    Ok(text_value(&world(vm).origin()))
}

/// `(element, whether)`: tells the page in a frame that it has the whole screen.
fn frame_screen(vm: &mut Vm, c: Call) -> Res {
    let on = vm.arg(c, 1).truthy();
    if let Some(node) = frame_at(vm, c)
        && let Some(Inner::Local(r)) = world(vm).frames.get(&node).map(|f| &f.inner)
    {
        let r = *r;
        vm.in_realm(r, |vm| hook(vm, "fullscreen", &[Value::Bool(on)]))?;
    }
    NOTHING
}

/// The page in use wants the whole screen, or gives it back. Returns false if
/// it is in no frame here.
pub fn wants_screen(vm: &mut Vm, on: bool) -> Res<bool> {
    let Some(a) = world(vm).above else { return Ok(false) };
    vm.in_realm(a.realm, |vm| {
        let e = wrap(vm, a.node);
        hook(vm, "frameWants", &[e, Value::Bool(on)])
    })?;
    Ok(true)
}

/// `(document, frame, message, origin)`: a message for a window elsewhere.
fn frame_post(vm: &mut Vm, c: Call) -> Res {
    let n = |vm: &Vm, i| if let Value::Num(n) = vm.arg(c, i) { n as u64 } else { 0 };
    let to = (n(vm, 0), n(vm, 1));
    let parcel = super::worker::parcel(vm, &vm.arg(c, 2));
    super::worker::ports_leave(&parcel.ports);
    let origin = arg_text(vm, c, 3)?;
    let w = world(vm);
    let from = w.number_for_others();
    (w.sink)(Output::Post { to, from, parcel, origin });
    NOTHING
}

/// `(document, address)`: leads a window elsewhere to another page.
fn frame_lead(vm: &mut Vm, c: Call) -> Res {
    let n = if let Value::Num(n) = vm.arg(c, 0) { n as u64 } else { 0 };
    let address = arg_text(vm, c, 1)?;
    let w = world(vm);
    let Ok(url) = Url::parse(&address) else { return NOTHING };
    let own = w.frames.iter().find(|(_, f)| matches!(f.inner, Inner::Remote(id) if id == n)).map(|(n, _)| *n);
    let to = Navigation { referrer: Some(w.url.clone()), ..url.into() };
    match own {
        Some(node) => go(vm, node, to),
        None => (w.sink)(Output::Lead(n, to)),
    }
    NOTHING
}

/// `(name, address)`: opens another window. Returns its number, or 0 if the
/// user has done nothing that could be the reason.
fn popup(vm: &mut Vm, c: Call) -> Res {
    let name = arg_text(vm, c, 0)?;
    let to = match vm.arg(c, 1) {
        Value::Null => None,
        _ => match Url::parse(&arg_text(vm, c, 1)?) {
            Ok(u) => Some(u),
            Err(_) => return Ok(Value::Num(0.0)),
        },
    };
    let w = world(vm);
    if w.popups.len() >= MAX_FRAMES || !super::media::is_active_now(w) {
        return Ok(Value::Num(0.0));
    }
    let number = w.popups.len() as u64 + 1;
    w.popups.push(name.clone());
    let from = w.number_for_others();
    (w.sink)(Output::Popup { number, from, to, name });
    Ok(Value::Num((POPUP + number) as f64))
}

/// Leads the newest window with this name elsewhere, if the page in use has
/// opened one.
pub fn lead_popup(vm: &mut Vm, name: &str, to: Navigation) -> bool {
    let w = world(vm);
    let Some(i) = w.popups.iter().rposition(|n| n == name && !n.is_empty()) else { return false };
    (w.sink)(Output::Lead(POPUP + i as u64 + 1, to));
    true
}

/// The window that opened this one: both parts of its number, its address or
/// `null`, and the name that it gave.
fn opener(vm: &mut Vm, _: Call) -> Res {
    let Some(o) = world(vm).opener.clone() else { return Ok(Value::Null) };
    let url = o.url.map_or(Value::Null, |u| text_value(&u));
    let all = vec![Value::Num(o.window.0 as f64), Value::Num(o.window.1 as f64), url, text_value(&o.name)];
    Ok(Value::Obj(vm.new_array(all)))
}

fn window_number(vm: &Vm, c: Call) -> u64 {
    if let Value::Num(n) = vm.arg(c, 0) { n as u64 } else { 0 }
}

/// Closes a window that this page has opened.
fn window_shut(vm: &mut Vm, c: Call) -> Res {
    let n = window_number(vm, c);
    (world(vm).sink)(Output::Shut(n));
    NOTHING
}

fn window_front(vm: &mut Vm, c: Call) -> Res {
    let n = window_number(vm, c);
    (world(vm).sink)(Output::Front(n));
    NOTHING
}

/// `(name, address)`: loads a page into the frame with this name. Returns
/// whether there is one.
fn frame_target(vm: &mut Vm, c: Call) -> Res {
    let (name, address) = (arg_text(vm, c, 0)?, arg_text(vm, c, 1)?);
    let Ok(url) = Url::parse(&address) else { return Ok(Value::Bool(false)) };
    let from = world(vm).url.clone();
    Ok(Value::Bool(go_by_name(vm, &name, Navigation { referrer: Some(from), ..url.into() })))
}

/// Looks for a frame with this name in all pages on this thread.
pub fn go_by_name(vm: &mut Vm, name: &str, to: Navigation) -> bool {
    if name.is_empty() || name.starts_with('_') {
        return false;
    }
    let named = |vm: &Vm, r: u32| {
        let w = world_at(vm, r)?;
        w.frames.keys().copied().find(|n| w.doc().attr(*n, "name") == Some(name)).map(|n| (r, n))
    };
    let found = named(vm, vm.realm()).or_else(|| open_worlds(vm).into_iter().find_map(|r| named(vm, r)));
    let Some((r, node)) = found else { return false };
    vm.in_realm(r, |vm| go(vm, node, to));
    true
}

/// A message from a window elsewhere.
pub fn posted(vm: &mut Vm, to: u64, from: Address, origin: &str, mut parcel: Parcel) {
    let realm = if to == 0 {
        Some(vm.realm())
    } else {
        open_worlds(vm).into_iter().find(|r| world_at(vm, *r).is_some_and(|w| w.number_for_others() == to))
    };
    let Some(realm) = realm else { return };
    vm.in_realm(realm, |vm| {
        vm.enter(|vm| {
            parcel.ports = super::worker::ports_arrive(&parcel.ports);
            let what = super::worker::unparcel(vm, parcel);
            let args = [Value::Num(from.0 as f64), Value::Num(from.1 as f64), text_value(origin), what];
            if let Err(e) = hook(vm, "posted", &args) {
                report(vm, e);
            }
        });
    });
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("frameWindow", 1, frame_window),
    ("frameDocument", 1, frame_document),
    ("frameList", 1, frame_list),
    ("frameAbove", 0, frame_above),
    ("frameAround", 0, frame_around),
    ("frameCaller", 0, frame_caller),
    ("frameOrigin", 0, frame_origin),
    ("framePost", 4, frame_post),
    ("frameScreen", 2, frame_screen),
    ("frameLead", 2, frame_lead),
    ("frameTarget", 2, frame_target),
    ("popup", 2, popup),
    ("opener", 0, opener),
    ("windowShut", 1, window_shut),
    ("windowFront", 1, window_front),
];
