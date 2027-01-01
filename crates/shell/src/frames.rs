//! Pages in frames that run in another process than the page around them.
//!
//! The browser starts them, tells them their size, puts their pictures into
//! that of the page around, and carries input and messages. It believes the
//! page around only what concerns that page: where its frames are. It never
//! gets to know what is in them, and it cannot act there for the user, because
//! only what the user really did is passed on.

use crate::internal;
use crate::proto::{Framed, Hole, Look, Mail, Open, TabEvent, TabInput, ToSite, Under, Wish};
use crate::shared::Picture;
use crate::sites::{self, Event, Guest, Site, Sites, What};
use crate::tab::Arrived;
use crate::wire::Blob;
use fastshark_engine::paint::Rect;
use fastshark_engine::script::MouseKind;
use fastshark_engine::script::frames::{Address, Around, Limits, NEWEST, Opener, POPUP};
use fastshark_engine::{Navigation, Url, Viewport, cookies, page};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Frames get larger numbers than tabs.
pub const FIRST: u64 = 1 << 40;
/// Stands for the small window with a film, which is no tab.
pub const SMALL: u64 = FIRST - 1;
/// Ports get numbers that no process gives itself.
const FIRST_PORT: u64 = 1 << 52;
/// Frames of one tab, and how deep they may lie in each other.
const MAX_FRAMES: usize = 200;
const MAX_DEPTH: usize = 8;
/// A larger frame is not drawn.
const MAX_PIXELS: usize = 24 << 20;
const MAX_PORTS: usize = 100_000;
/// After something the user did, a page may do more.
const GRACE: Duration = Duration::from_secs(3);

/// The page for a frame, or why there is none.
pub struct Arrival {
    frame: u64,
    load: u64,
    limits: Limits,
    what: Result<Came, String>,
    referrer: Option<Url>,
}

enum Came {
    /// It has the origin of the page around.
    Here(Arrived),
    There(Arrived, Arc<Site>),
}

/// A page that has frames: that of a tab, or one in a frame.
struct Slot {
    site: Arc<Site>,
    doc: u64,
    url: Url,
    /// See `Response::apart`.
    apart: bool,
}

/// A tab that a page has opened, as long as both know each other.
struct Popup {
    /// The page or frame that did it, its document then, the frame inside of
    /// it, and how it calls the window.
    by: u64,
    doc: u64,
    inner: u64,
    number: u64,
    name: String,
}

#[derive(Clone, Copy)]
struct Place {
    area: Rect,
    clip: Rect,
    below: Option<u32>,
    /// Those with a higher number lie above the others.
    order: usize,
}

struct Frame {
    tab: u64,
    /// The tab or frame with the page around, and how that calls this one.
    up: u64,
    number: u64,
    name: String,
    limits: Limits,
    /// What was asked for last, and the numbers that the page around gave it.
    load: u64,
    asked: u64,
    shown: Option<Slot>,
    /// A page that is being made.
    opening: Option<Slot>,
    size: (f32, f32),
    places: Vec<Place>,
    picture: Option<Picture>,
    front: Option<u8>,
    clear: bool,
    look: Look,
    touched: Option<Instant>,
    wheel: Option<Instant>,
    /// What it was told about the keyboard.
    told: Option<(bool, bool)>,
}

struct Root {
    slot: Slot,
    scale: f32,
    visible: bool,
    touched: Option<Instant>,
    /// The frame that gets the keyboard, and the one under the mouse.
    focus: Option<u64>,
    hover: Option<u64>,
    awake: HashSet<u64>,
    /// The keyboard belongs to the page of this tab.
    active: bool,
    told: Option<(bool, bool)>,
    /// What is being looked for.
    query: Option<String>,
}

/// The two processes that have an end of a pipe, and how they call it.
struct Pipe {
    ends: [(Arc<Site>, u64); 2],
}

/// A picture that a page in a frame has finished.
pub struct Drawn<'a> {
    pub buffer: u32,
    pub half: u8,
    pub holes: &'a [Hole],
    pub clear: bool,
}

/// What the window has to do for a page in a frame.
pub enum Wanted {
    /// Something that any page of the tab may ask for.
    Event(u64, TabEvent),
    /// A question of a frame in this tab: its document, and where that is from.
    Ask(u64, (u64, u64, String), TabEvent),
    /// The picture of a tab has changed.
    Redraw(u64),
    /// The page of the tab should make way for this one.
    Leave(u64, Navigation),
    /// The first is the frame that wants the whole screen, or gives it back.
    Full(u64, u64, bool),
    /// This frame with this document would like to have files.
    Choose {
        slot: u64,
        doc: u64,
        accept: String,
        many: bool,
    },
    /// For the tab, from this page or frame.
    Menu(u64, u64, Under),
    /// A new tab in front, empty without an address. Its number goes to
    /// `is_popup`.
    Popup {
        tab: u64,
        by: u64,
        doc: u64,
        inner: u64,
        number: u64,
        to: Option<Navigation>,
        name: String,
    },
    /// A page wants this tab to be closed, or to be in front.
    Shut(u64),
    Front(u64),
}

pub struct Frames {
    sites: Arc<Sites>,
    roots: HashMap<u64, Root>,
    all: HashMap<u64, Frame>,
    next: u64,
    /// What the mouse did last, and the tab or frame that was told.
    sent: VecDeque<(u64, u64, TabInput)>,
    pipes: HashMap<u64, Pipe>,
    /// The pipe by process and number.
    ends: HashMap<(u64, u64), u64>,
    /// By the tab that was opened.
    popups: HashMap<u64, Popup>,
}

fn rect(((x0, y0), (x1, y1)): ((i32, i32), (i32, i32))) -> Rect {
    Rect { x0, y0, x1, y1 }
}

impl Frames {
    pub fn new(sites: Arc<Sites>) -> Frames {
        Frames {
            sites,
            roots: HashMap::new(),
            all: HashMap::new(),
            next: 0,
            sent: VecDeque::new(),
            pipes: HashMap::new(),
            ends: HashMap::new(),
            popups: HashMap::new(),
        }
    }

    fn next(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// A tab has another page, so nothing is left of its frames.
    pub fn begin(&mut self, tab: u64, site: &Arc<Site>, doc: u64, url: &Url, apart: bool) {
        let old = self.roots.get(&tab).map(|r| (r.scale, r.visible));
        self.close(tab);
        let (scale, visible) = old.unwrap_or((1.0, true));
        let slot = Slot { site: site.clone(), doc, url: url.clone(), apart };
        let root = Root {
            slot,
            scale,
            visible,
            touched: None,
            focus: None,
            hover: None,
            awake: HashSet::new(),
            active: visible,
            told: None,
            query: None,
        };
        self.roots.insert(tab, root);
        self.tell_opener(tab);
        self.refocus(tab);
    }

    /// Another address for the same page.
    pub fn moved(&mut self, tab: u64, url: &Url) {
        if let Some(r) = self.roots.get_mut(&tab) {
            r.slot.url = url.clone();
        }
        self.tell_opener(tab);
    }

    // ---- Windows that pages open ----

    /// The window did what it wanted.
    pub fn is_popup(&mut self, tab: u64, by: u64, doc: u64, inner: u64, number: u64, name: String) {
        self.popups.insert(tab, Popup { by, doc, inner, number, name });
    }

    /// What a page that comes into this tab may know about the one that has
    /// opened it. Pages that want to be apart end the acquaintance.
    pub fn opener(&mut self, tab: u64, url: &Url, apart: bool) -> Option<Opener> {
        let p = self.popups.get(&tab)?;
        let by = self.slot(p.by)?;
        let same = by.url.origin() == url.origin();
        if (apart || by.apart) && !(apart && by.apart && same) {
            self.forget_popup(tab);
            return None;
        }
        let url = same.then(|| by.url.to_string());
        Some(Opener { window: (p.by, p.inner), url, name: p.name.clone() })
    }

    /// The page that opened a window hears where that is, if it may know.
    fn tell_opener(&self, tab: u64) {
        let (Some(p), Some(r)) = (self.popups.get(&tab), self.roots.get(&tab)) else { return };
        let Some(by) = self.slot(p.by).filter(|s| s.doc == p.doc) else { return };
        let url = &r.slot.url;
        let url = (by.url.origin() == url.origin() || url.scheme() == "about").then(|| url.to_string());
        self.tell(p.by, TabInput::Window(POPUP + p.number, false, url));
    }

    fn forget_popup(&mut self, tab: u64) {
        if let Some(p) = self.popups.remove(&tab)
            && self.slot(p.by).is_some_and(|s| s.doc == p.doc)
        {
            self.tell(p.by, TabInput::Window(POPUP + p.number, true, None));
        }
    }

    /// A tab is closed for good. Returns the one that has opened it.
    pub fn ended(&mut self, tab: u64) -> Option<u64> {
        let by = self.popups.get(&tab).map(|p| self.all.get(&p.by).map_or(p.by, |f| f.tab));
        self.forget_popup(tab);
        let own = |p: &Popup| p.by == tab || self.all.get(&p.by).is_some_and(|f| f.tab == tab);
        let orphans: Vec<(u64, u64)> = self.popups.iter().filter(|(_, p)| own(p)).map(|(t, p)| (*t, p.by)).collect();
        for (t, by) in orphans {
            self.popups.remove(&t);
            self.tell(t, TabInput::Window(by, true, None));
        }
        self.close(tab);
        by
    }

    /// Whether a page has opened this tab.
    pub fn has_opener(&self, tab: u64) -> bool {
        self.popups.contains_key(&tab)
    }

    /// The window that a page means by a number.
    fn meant(&self, slot: u64, doc: u64, id: u64) -> Option<u64> {
        if id < POPUP {
            return Some(id);
        }
        let is_it = |p: &Popup| (p.by, p.doc, p.number) == (slot, doc, id - POPUP);
        self.popups.iter().find(|(_, p)| is_it(p)).map(|(t, _)| *t)
    }

    /// Whether one of these tabs has opened the other, perhaps by a third.
    fn are_acquainted(&self, a: u64, b: u64) -> bool {
        let first = |mut t: u64| {
            // Nobody opens the one that has opened it.
            while let Some(p) = self.popups.get(&t) {
                t = self.all.get(&p.by).map_or(p.by, |f| f.tab);
            }
            t
        };
        a == b || first(a) == first(b)
    }

    pub fn close(&mut self, tab: u64) {
        self.roots.remove(&tab);
        let all: Vec<u64> = self.all.iter().filter(|(_, f)| f.tab == tab).map(|(id, _)| *id).collect();
        all.into_iter().for_each(|id| self.drop_frame(id));
    }

    /// Ends a frame and those inside.
    fn drop_frame(&mut self, id: u64) {
        let Some(f) = self.all.remove(&id) else { return };
        for s in f.shown.iter().chain(&f.opening) {
            s.site.send(ToSite::Close { tab: id });
        }
        self.sites.forget_tab(id);
        if let Some(r) = self.roots.get_mut(&f.tab) {
            r.awake.remove(&id);
            r.focus = r.focus.filter(|x| *x != id);
            r.hover = r.hover.filter(|x| *x != id);
        }
        self.drop_inside(id);
    }

    fn drop_inside(&mut self, slot: u64) {
        let inside: Vec<u64> = self.all.iter().filter(|(_, f)| f.up == slot).map(|(id, _)| *id).collect();
        inside.into_iter().for_each(|id| self.drop_frame(id));
    }

    fn slot(&self, id: u64) -> Option<&Slot> {
        match self.all.get(&id) {
            Some(f) => f.shown.as_ref(),
            None => self.roots.get(&id).map(|r| &r.slot),
        }
    }

    /// The tab that a page belongs to, if this process has this page.
    fn tab_of(&self, site: u64, slot: u64, doc: u64) -> Option<u64> {
        self.slot(slot).filter(|s| s.site.id == site && s.doc == doc)?;
        Some(self.all.get(&slot).map_or(slot, |f| f.tab))
    }

    /// Tells a frame, if it still shows this document.
    pub fn tell_page(&self, slot: u64, doc: u64, i: TabInput) {
        if self.slot(slot).is_some_and(|s| s.doc == doc) {
            self.tell(slot, i);
        }
    }

    pub fn tell(&self, slot: u64, i: TabInput) {
        if let Some(s) = self.slot(slot) {
            s.site.tab(slot, i);
        }
    }

    fn of_tab(&self, tab: u64) -> impl Iterator<Item = (u64, &Frame)> {
        self.all.iter().filter(move |(_, f)| f.tab == tab).map(|(id, f)| (*id, f))
    }

    // ---- What happens to the whole tab ----

    pub fn set_scale(&mut self, tab: u64, scale: f32) {
        let Some(r) = self.roots.get_mut(&tab).filter(|r| r.scale != scale) else { return };
        r.scale = scale;
        let all: Vec<u64> = self.of_tab(tab).map(|f| f.0).collect();
        all.into_iter().for_each(|id| self.fit(id));
    }

    pub fn set_visible(&mut self, tab: u64, on: bool) {
        let Some(r) = self.roots.get_mut(&tab).filter(|r| r.visible != on) else { return };
        r.visible = on;
        for (id, f) in self.all.iter_mut().filter(|(_, f)| f.tab == tab) {
            for s in f.shown.iter().chain(&f.opening) {
                s.site.tab(*id, TabInput::Visible(on));
                if !on {
                    s.site.send(ToSite::NoBuffer { tab: *id });
                }
            }
            if !on {
                (f.picture, f.front) = (None, None);
            }
        }
        if on {
            let all: Vec<u64> = self.of_tab(tab).map(|f| f.0).collect();
            all.into_iter().for_each(|id| self.fit(id));
        }
    }

    /// Looks for something in a tab and its frames, or no longer.
    pub fn find(&mut self, tab: u64, query: Option<String>) {
        let Some(r) = self.roots.get_mut(&tab) else { return };
        r.query.clone_from(&query);
        let i = query.map_or(TabInput::FindEnd, TabInput::Find);
        for slot in [tab].into_iter().chain(self.seen_frames(tab)) {
            self.tell(slot, i.clone());
        }
    }

    /// Those that the user can see, always in the same order.
    fn seen_frames(&self, tab: u64) -> Vec<u64> {
        let is_large = |f: &Frame| f.shown.is_some() && f.size.0 >= 16.0 && f.size.1 >= 16.0;
        let mut all: Vec<u64> = self.of_tab(tab).filter(|(_, f)| is_large(f)).map(|f| f.0).collect();
        all.sort_unstable();
        all
    }

    /// The number of the current match, and how many there are. `own`: those of
    /// the page of the tab itself.
    pub fn found(&self, tab: u64, own: (usize, usize)) -> (Option<usize>, usize) {
        let frames = self.seen_frames(tab).into_iter().filter_map(|id| Some(self.all.get(&id)?.look.found));
        [own].into_iter().chain(frames).fold((None, 0), |(at, sum), (i, n)| {
            let n = n.min(1 << 24);
            (at.or((i < n).then_some(sum + i)), sum + n)
        })
    }

    /// Makes this match the current one, wherever it is.
    pub fn find_go(&self, tab: u64, own: usize, mut to: usize) {
        let mut goal = (to < own).then_some(tab);
        self.tell(tab, TabInput::FindAt(goal.map(|_| to)));
        to = to.saturating_sub(own);
        for id in self.seen_frames(tab) {
            let count = self.all.get(&id).map_or(0, |f| f.look.found.1.min(1 << 24));
            let here = goal.is_none() && to < count;
            self.tell(id, TabInput::FindAt(here.then_some(to)));
            if here {
                goal = Some(id);
                let mut at = id;
                while let Some(f) = self.all.get(&at) {
                    self.tell(f.up, TabInput::ToFrame(f.number));
                    at = f.up;
                }
            }
            to = to.saturating_sub(count);
        }
    }

    /// The keyboard belongs to the page of this tab, or to none.
    pub fn set_active(&mut self, tab: Option<u64>) {
        let new = |id: &u64| Some(*id) == tab;
        let changed: Vec<u64> = self.roots.iter().filter(|(id, r)| r.active != new(id)).map(|r| *r.0).collect();
        for id in changed {
            if let Some(r) = self.roots.get_mut(&id) {
                r.active = !r.active;
            }
            self.refocus(id);
        }
    }

    /// Tells the pages of a tab who of them has the keyboard now.
    fn refocus(&mut self, tab: u64) {
        let Some(r) = self.roots.get(&tab) else { return };
        let own = r.focus.filter(|f| self.all.contains_key(f)).unwrap_or(tab);
        let mut has = Vec::new();
        let mut at = r.active.then_some(own);
        while let Some(id) = at {
            has.push(id);
            at = self.all.get(&id).map(|f| f.up);
        }
        let of = |id: u64| (has.contains(&id), has.first() == Some(&id));
        let mut news = Vec::new();
        for (id, f) in self.all.iter_mut().filter(|(_, f)| f.tab == tab && f.shown.is_some()) {
            if f.told.replace(of(*id)) != Some(of(*id)) {
                news.push(*id);
            }
        }
        if let Some(r) = self.roots.get_mut(&tab)
            && r.told.replace(of(tab)) != Some(of(tab))
        {
            news.push(tab);
        }
        for id in news {
            self.tell(id, TabInput::Focused(of(id).0, of(id).1, !has.is_empty() && !of(id).1));
        }
    }

    /// Whether something plays in one of the frames.
    pub fn is_awake(&self, tab: u64) -> bool {
        self.roots.get(&tab).is_some_and(|r| !r.awake.is_empty())
    }

    /// Cursor and link of the frame under the mouse.
    pub fn look(&self, tab: u64) -> Option<&Look> {
        self.roots.get(&tab)?.hover.and_then(|f| self.all.get(&f)).map(|f| &f.look)
    }

    /// The processes that make pages in frames of a tab.
    /// The page of a tab and all in frames there, by what their process calls
    /// them.
    pub fn slots_of(&self, tab: u64) -> Vec<(u64, Arc<Site>)> {
        let root = self.roots.get(&tab).map(|r| (tab, r.slot.site.clone()));
        let of = |(id, f): (u64, &Frame)| f.shown.as_ref().map(|s| (id, s.site.clone()));
        root.into_iter().chain(self.of_tab(tab).filter_map(of)).collect()
    }

    pub fn sites_of(&self, tab: u64) -> Vec<Arc<Site>> {
        let mut out: Vec<Arc<Site>> = Vec::new();
        for (_, f) in self.of_tab(tab) {
            if let Some(s) = &f.shown
                && !out.iter().any(|o| Arc::ptr_eq(o, &s.site))
            {
                out.push(s.site.clone());
            }
        }
        out
    }

    /// Tells a frame how large it is, and where to draw if it is to be seen.
    fn fit(&mut self, id: u64) {
        let Some(f) = self.all.get(&id) else { return };
        let Some(r) = self.roots.get(&f.tab) else { return };
        let (scale, visible) = (r.scale, r.visible);
        let viewport = Viewport { width: f.size.0, height: f.size.1 };
        for s in f.shown.iter().chain(&f.opening) {
            s.site.tab(id, TabInput::Viewport(viewport, scale));
        }
        let Some(site) = f.shown.as_ref().map(|s| s.site.clone()) else { return };
        let px = |v: f32| (v * scale).round().clamp(0.0, 8192.0) as u32;
        // The place says exactly how many pixels there are.
        let size = f.places.first().map_or((px(f.size.0), px(f.size.1)), |p| {
            ((p.area.x1 - p.area.x0).clamp(0, 8192) as u32, (p.area.y1 - p.area.y0).clamp(0, 8192) as u32)
        });
        let pixels = size.0 as usize * size.1 as usize;
        if !visible || f.places.is_empty() || pixels == 0 || pixels > MAX_PIXELS {
            return;
        }
        if f.picture.as_ref().is_some_and(|p| (p.width, p.height) == size) {
            return;
        }
        let number = self.next() as u32;
        let Some(p) = Picture::new(number, size.0, size.1) else { return };
        let (width, height) = size;
        if site.hand_over(p.memory(), |handle| ToSite::Buffer { tab: id, id: p.id, width, height, handle })
            && let Some(f) = self.all.get_mut(&id)
        {
            (f.picture, f.front) = (Some(p), None);
        }
    }

    // ---- What pages want ----

    /// Handles an event of a page if it is about frames, or comes from one.
    /// Everything else is returned for the window.
    pub fn event(&mut self, site: u64, slot: u64, doc: u64, e: TabEvent) -> Vec<Wanted> {
        if let TabEvent::Opened { .. } = e {
            if self.all.contains_key(&slot) {
                return self.opened(site, slot, doc);
            }
            return vec![Wanted::Event(slot, e)];
        }
        let Some(tab) = self.tab_of(site, slot, doc) else {
            // The window knows best about pages of tabs.
            return if slot < FIRST { vec![Wanted::Event(slot, e)] } else { Vec::new() };
        };
        let inner = slot >= FIRST;
        let asked = self.touched(slot);
        match e {
            TabEvent::Frame(w) => self.ask(tab, slot, w),
            TabEvent::FrameSize(number, w, h) => {
                let ok = |v: f32| if v.is_finite() { v.clamp(0.0, 1e5) } else { 0.0 };
                if let Some(id) = self.child(slot, number)
                    && let Some(f) = self.all.get_mut(&id)
                {
                    f.size = (ok(w), ok(h));
                    self.fit(id);
                }
            }
            TabEvent::FrameGone(number) => {
                if let Some(id) = self.child(slot, number) {
                    self.drop_frame(id);
                }
            }
            TabEvent::Post { to, from, mail, origin } => {
                if let Some(id) = self.meant(slot, doc, to.0) {
                    self.post(tab, slot, (id, to.1), from, mail, &origin);
                }
            }
            TabEvent::Lead(id, url, post) => {
                let Some(id) = self.meant(slot, doc, id) else { return Vec::new() };
                return self.lead(tab, slot, id, url, post, asked);
            }
            TabEvent::Popup { number, from, to, name } => {
                let sandboxed = self.all.get(&slot).is_some_and(|f| f.limits.alone);
                let ok = to.as_ref().is_none_or(|u| matches!(u.scheme(), "http" | "https"));
                if !asked || !ok || sandboxed || self.popups.len() >= MAX_FRAMES {
                    self.tell(slot, TabInput::Window(POPUP.saturating_add(number), true, None));
                    return Vec::new();
                }
                let referrer = self.slot(slot).map(|s| s.url.clone());
                let to = to.map(|u| Navigation { referrer, ..u.into() });
                let name = name.chars().take(1000).collect();
                return vec![Wanted::Popup { tab, by: slot, doc, inner: from, number, to, name }];
            }
            TabEvent::Shut(0) if !inner => return vec![Wanted::Shut(slot)],
            TabEvent::Shut(id) if id >= POPUP => {
                return self.meant(slot, doc, id).map(Wanted::Shut).into_iter().collect();
            }
            TabEvent::Front(NEWEST) if asked => return vec![Wanted::Front(NEWEST)],
            TabEvent::Front(id) if asked && id >= POPUP => {
                return self.meant(slot, doc, id).map(Wanted::Front).into_iter().collect();
            }
            TabEvent::Shut(_) | TabEvent::Front(_) => {}
            TabEvent::Pass(n, id) => self.pass(slot, n, id),
            TabEvent::Left(id) => self.left(tab, slot, id),
            TabEvent::Mine => {
                if let Some(r) = self.roots.get_mut(&tab) {
                    r.focus = inner.then_some(slot);
                }
                self.refocus(tab);
            }
            TabEvent::Unscrolled(dy) if inner => {
                let Some(f) = self.all.get_mut(&slot) else { return Vec::new() };
                let recent = f.wheel.take().is_some_and(|t| t.elapsed() < Duration::from_secs(1));
                if recent && dy.is_finite() {
                    let up = f.up;
                    self.tell(up, TabInput::ScrollBy(dy.clamp(-2000.0, 2000.0), true));
                }
            }
            e if !inner => return vec![Wanted::Event(slot, e)],
            TabEvent::Loaded => {
                if let Some(f) = self.all.get(&slot) {
                    self.tell(f.up, TabInput::Framed(f.number, f.asked, Framed::Loaded));
                }
            }
            TabEvent::Navigate { url, post, new_tab, saved, .. } => {
                if new_tab {
                    return if asked {
                        vec![Wanted::Event(tab, TabEvent::Navigate { url, post, replace: false, new_tab, saved })]
                    } else {
                        Vec::new()
                    };
                }
                self.go(slot, Navigation { post: post.map(Arc::new), ..url.into() });
            }
            TabEvent::Reload => {
                if let Some(url) = self.slot(slot).map(|s| s.url.clone()) {
                    self.go(slot, Navigation { reload: true, ..url.into() });
                }
            }
            TabEvent::Entry { url, .. } => {
                if let Some(s) = self.all.get_mut(&slot).and_then(|f| f.shown.as_mut())
                    && s.url.origin() == url.origin()
                {
                    s.url = url;
                }
            }
            TabEvent::Dialog { .. } => {
                let host = self.slot(slot).and_then(|s| s.url.host_str()).unwrap_or_default().to_string();
                return vec![Wanted::Ask(tab, (slot, doc, host), e)];
            }
            TabEvent::Unused(_) => return vec![Wanted::Event(tab, e)],
            TabEvent::Awake(on) => {
                if let Some(r) = self.roots.get_mut(&tab) {
                    if on {
                        r.awake.insert(slot)
                    } else {
                        r.awake.remove(&slot)
                    };
                }
                return vec![Wanted::Redraw(tab)];
            }
            TabEvent::Choose { accept, many } => {
                if asked {
                    return vec![Wanted::Choose { slot, doc, accept, many }];
                }
                self.tell(slot, TabInput::Chosen(Vec::new()));
            }
            TabEvent::Menu(u) if asked => return vec![Wanted::Menu(tab, slot, u)],
            TabEvent::Copy(_) if asked => return vec![Wanted::Event(tab, e)],
            TabEvent::Fullscreen(on) => {
                if asked || !on {
                    return vec![Wanted::Full(tab, slot, on)];
                }
                self.tell(slot, TabInput::Fullscreen(false));
            }
            TabEvent::Log { .. } => return vec![Wanted::Event(tab, e)],
            _ => {}
        }
        Vec::new()
    }

    /// Whether the user has just done something there.
    fn touched(&self, slot: u64) -> bool {
        let t = match self.all.get(&slot) {
            Some(f) => f.touched,
            None => self.roots.get(&slot).and_then(|r| r.touched),
        };
        t.is_some_and(|t| t.elapsed() < GRACE)
    }

    /// The tab in which this process shows this document, whether the user has
    /// just done something there, and the process.
    pub fn holder(&self, site: u64, slot: u64, doc: u64) -> Option<(u64, bool, Arc<Site>)> {
        let tab = self.tab_of(site, slot, doc)?;
        Some((tab, self.touched(slot), self.slot(slot)?.site.clone()))
    }

    fn child(&self, up: u64, number: u64) -> Option<u64> {
        self.all.iter().find(|(_, f)| f.up == up && f.number == number).map(|(id, _)| *id)
    }

    /// The pages around a frame, from the inside out.
    fn around(&self, up: u64) -> Vec<(u64, &Slot)> {
        let mut out = Vec::new();
        let mut at = Some(up);
        while let Some(id) = at {
            out.extend(self.slot(id).map(|s| (id, s)));
            at = self.all.get(&id).map(|f| f.up);
        }
        out
    }

    /// A page wants something in one of its frames.
    fn ask(&mut self, tab: u64, up: u64, w: Wish) {
        let id = match self.child(up, w.number) {
            Some(id) => id,
            None => {
                if self.of_tab(tab).count() >= MAX_FRAMES || self.around(up).len() > MAX_DEPTH {
                    return self.tell(up, TabInput::Framed(w.number, w.load, Framed::Failed));
                }
                let id = FIRST + self.next();
                let f = Frame {
                    tab,
                    up,
                    number: w.number,
                    name: String::new(),
                    limits: w.limits,
                    load: 0,
                    asked: 0,
                    shown: None,
                    opening: None,
                    size: (0.0, 0.0),
                    places: Vec::new(),
                    picture: None,
                    front: None,
                    clear: false,
                    look: Look::default(),
                    touched: None,
                    wheel: None,
                    told: None,
                };
                self.all.insert(id, f);
                id
            }
        };
        let from = self.slot(up).map(|s| s.url.clone());
        if let Some(f) = self.all.get_mut(&id) {
            (f.name, f.limits, f.asked) = (w.name.chars().take(1000).collect(), w.limits, w.load);
            f.size = (w.size.0.clamp(0.0, 1e5), w.size.1.clamp(0.0, 1e5));
        }
        let to = Navigation { post: w.post.map(Arc::new), referrer: from, ..w.url.into() };
        self.load(id, to, w.text);
    }

    /// A page in a frame leads to another.
    fn go(&mut self, id: u64, mut to: Navigation) {
        to.referrer = self.slot(id).map(|s| s.url.clone());
        self.load(id, to, None);
    }

    fn load(&mut self, id: u64, to: Navigation, text: Option<String>) {
        let load = self.next();
        let Some(f) = self.all.get_mut(&id) else { return };
        f.load = load;
        let limits = f.limits;
        let (tab, up) = (f.tab, f.up);
        let Some(top) = self.roots.get(&tab).map(|r| r.slot.url.clone()) else { return };
        let around: Vec<Url> = self.around(up).into_iter().map(|(_, s)| s.url.clone()).collect();
        let sites = self.sites.clone();
        let work = move || {
            let get = std::panic::AssertUnwindSafe(|| fetch(&sites, id, &to, text, limits, &around, &top));
            let what = std::panic::catch_unwind(get).unwrap_or_else(|_| Err("belső hiba".into()));
            let arrival = Arrival { frame: id, load, limits, what, referrer: to.referrer };
            (sites.sink)(Event { site: 0, what: What::Framed(Box::new(arrival)) });
        };
        sites::with_stack("frame", work);
    }

    /// The page for a frame is here.
    pub fn arrived(&mut self, a: Arrival) {
        let Some(f) = self.all.get(&a.frame).filter(|f| f.load == a.load) else { return };
        let (up, number, asked, tab) = (f.up, f.number, f.asked, f.tab);
        match a.what {
            Ok(Came::Here(d)) => {
                self.drop_frame(a.frame);
                let Arrived { url, posted, status, content_type, body, rules, .. } = d;
                let here = Framed::Here { url, posted, status, content_type, body, rules };
                self.tell(up, TabInput::Framed(number, asked, here));
            }
            Ok(Came::There(d, site)) => {
                let doc = self.next();
                let origin = |s: &Slot| s.url.origin().ascii_serialization();
                let outer = self.around(up).into_iter().map(|(id, s)| (id, origin(s))).collect();
                let Some(r) = self.roots.get(&tab) else { return };
                let (scale, visible) = (r.scale, r.visible);
                let Some(f) = self.all.get_mut(&a.frame) else { return };
                if let Some(s) = f.opening.take() {
                    s.site.send(ToSite::Cancel { tab: a.frame });
                }
                let around = Around { own: a.frame, outer, name: f.name.clone(), alone: a.limits.alone };
                let open = Open {
                    tab: a.frame,
                    doc,
                    url: d.url.clone(),
                    posted: d.posted,
                    status: d.status,
                    content_type: d.content_type,
                    body: d.body,
                    rules: d.rules,
                    viewport: Viewport { width: f.size.0, height: f.size.1 },
                    scale,
                    visible,
                    scroll: 0.0,
                    referrer: a.referrer,
                    history: 1.into(),
                    scripts: !a.limits.no_scripts,
                    tools: false,
                    kept: Blob::default(),
                    around: Some(around),
                    opener: None,
                };
                f.opening = Some(Slot { site: site.clone(), doc, url: d.url, apart: false });
                self.sites.open(&site, open);
                self.tell(up, TabInput::Framed(number, asked, Framed::There(a.frame)));
            }
            Err(_) => self.tell(up, TabInput::Framed(number, asked, Framed::Failed)),
        }
    }

    fn opened(&mut self, site: u64, id: u64, doc: u64) -> Vec<Wanted> {
        let Some(f) = self.all.get_mut(&id) else { return Vec::new() };
        let Some(new) = f.opening.take_if(|s| s.site.id == site && s.doc == doc) else { return Vec::new() };
        let same = f.shown.as_ref().is_some_and(|s| Arc::ptr_eq(&s.site, &new.site));
        if let Some(old) = f.shown.replace(new).filter(|_| !same) {
            old.site.send(ToSite::Close { tab: id });
        }
        if !same {
            (f.picture, f.front) = (None, None);
        }
        (f.look, f.told) = (Look::default(), None);
        let tab = f.tab;
        self.drop_inside(id);
        self.fit(id);
        self.refocus(tab);
        if let Some(q) = self.roots.get(&tab).and_then(|r| r.query.clone()) {
            self.tell(id, TabInput::Find(q));
        }
        vec![Wanted::Redraw(tab)]
    }

    /// A process has ended.
    pub fn gone(&mut self, site: u64) {
        let is_it = |s: &Slot| s.site.id == site;
        let all: Vec<u64> =
            self.all.iter().filter(|(_, f)| f.shown.iter().chain(&f.opening).any(is_it)).map(|(id, _)| *id).collect();
        for id in all {
            let Some(f) = self.all.get_mut(&id) else { continue };
            (f.shown, f.opening, f.picture, f.front) = (None, None, None, None);
            let (up, number, asked) = (f.up, f.number, f.asked);
            self.drop_inside(id);
            self.tell(up, TabInput::Framed(number, asked, Framed::Loaded));
        }
        let dead: Vec<u64> =
            self.pipes.iter().filter(|(_, p)| p.ends.iter().any(|e| e.0.id == site)).map(|(n, _)| *n).collect();
        dead.into_iter().for_each(|n| self.drop_pipe(n));
    }

    /// Leads a window elsewhere: one that lies in this page, or the outermost.
    fn lead(
        &mut self,
        tab: u64,
        from: u64,
        id: u64,
        url: Url,
        post: Option<fastshark_engine::net::Post>,
        asked: bool,
    ) -> Vec<Wanted> {
        if !matches!(url.scheme(), "http" | "https") {
            return Vec::new();
        }
        let referrer = self.slot(from).map(|s| s.url.clone());
        let to = Navigation { post: post.map(Arc::new), referrer, ..url.into() };
        // A window that this page has opened, or the one that has opened it:
        // that only if the user did something, or if it is the same site.
        let target = self.all.get(&id).map_or(id, |f| f.tab);
        if target != tab {
            let origin = |id: u64| self.slot(id).map(|s| s.url.origin());
            let is_own = self.popups.get(&id).is_some_and(|p| p.by == from);
            let may = is_own || self.are_acquainted(tab, target) && (asked || origin(from) == origin(id));
            return if may && id == target { vec![Wanted::Leave(id, to)] } else { Vec::new() };
        }
        if id == tab {
            let may = self.all.get(&from).is_none_or(|f| !f.limits.no_top) && asked;
            return if may { vec![Wanted::Leave(tab, to)] } else { Vec::new() };
        }
        let inside = self.all.get(&id).is_some_and(|f| f.tab == tab) && self.around(id).iter().any(|a| a.0 == from);
        if inside {
            self.load(id, to, None);
        }
        Vec::new()
    }

    // ---- Messages ----

    fn post(&mut self, tab: u64, slot: u64, to: Address, from: u64, mail: Mail, origin: &str) {
        let target = self.all.get(&to.0).map_or(to.0, |f| f.tab);
        let (Some(sender), Some(receiver)) = (self.slot(slot), self.slot(to.0)) else { return };
        let alone = |id: u64| self.all.get(&id).is_some_and(|f| f.limits.alone);
        let name = |id: u64, s: &Slot| if alone(id) { "null".into() } else { s.url.origin().ascii_serialization() };
        if !self.are_acquainted(target, tab) || origin != "*" && origin != name(to.0, receiver) {
            return;
        }
        let own = name(slot, sender);
        let (a, b) = (sender.site.clone(), receiver.site.clone());
        let mail = Mail { ports: self.carry(&a, &b, &mail.ports), ..mail };
        // Whoever opened a window calls it in its own way.
        let known = self.popups.get(&slot).filter(|p| p.by == to.0 && Some(p.doc) == self.slot(to.0).map(|s| s.doc));
        let sender = known.map_or(slot, |p| POPUP + p.number);
        self.tell(to.0, TabInput::Posted { to: to.1, from: (sender, from), origin: own, mail });
    }

    /// Ports go from one process to another. Returns their names there.
    fn carry(&mut self, from: &Arc<Site>, to: &Arc<Site>, ports: &[u64]) -> Vec<u64> {
        let mut out = Vec::new();
        for port in ports.iter().take(100) {
            if self.pipes.len() >= MAX_PORTS || self.ends.contains_key(&(from.id, *port)) {
                continue;
            }
            let n = self.next();
            let far = FIRST_PORT + n;
            self.pipes.insert(n, Pipe { ends: [(from.clone(), *port), (to.clone(), far)] });
            self.ends.insert((from.id, *port), n);
            self.ends.insert((to.id, far), n);
            out.push(far);
        }
        out
    }

    fn drop_pipe(&mut self, n: u64) {
        if let Some(p) = self.pipes.remove(&n) {
            for (s, port) in &p.ends {
                self.ends.remove(&(s.id, *port));
            }
        }
    }

    /// Something for a port that another process has.
    pub fn port(&mut self, site: u64, port: u64, parcel: Mail) {
        let Some(n) = self.ends.get(&(site, port)).copied() else { return };
        let Some(p) = self.pipes.get(&n) else { return };
        let i = usize::from(p.ends[0].0.id == site && p.ends[0].1 == port);
        let ((from, _), (to, name)) = (p.ends[1 - i].clone(), p.ends[i].clone());
        let parcel = Mail { ports: self.carry(&from, &to, &parcel.ports), ..parcel };
        to.send(ToSite::Port { port: name, parcel });
    }

    // ---- Input ----

    /// The user does something with a tab.
    pub fn input(&mut self, tab: u64, mut i: TabInput) {
        let now = Instant::now();
        if let TabInput::Mouse { kind: MouseKind::Down, .. } = i
            && let Some(r) = self.roots.get_mut(&tab)
        {
            r.touched = Some(now);
        }
        if let TabInput::Mouse { kind: MouseKind::Leave, .. } = i {
            self.leave(tab);
        }
        match &mut i {
            TabInput::Mouse { .. } | TabInput::Wheel { .. } => self.send_mouse(tab, i),
            _ => {
                let focus = self.roots.get(&tab).and_then(|r| r.focus);
                let slot = focus.filter(|f| self.slot(*f).is_some()).unwrap_or(tab);
                if matches!(i, TabInput::Key(_) | TabInput::Paste(_)) {
                    match self.all.get_mut(&slot) {
                        Some(f) => f.touched = Some(now),
                        None => self.roots.get_mut(&tab).into_iter().for_each(|r| r.touched = Some(now)),
                    }
                }
                self.tell(slot, i);
            }
        }
    }

    fn send_mouse(&mut self, slot: u64, mut i: TabInput) {
        let number = self.next();
        if let TabInput::Mouse { n, .. } | TabInput::Wheel { n, .. } = &mut i {
            *n = number;
        }
        self.tell(slot, i.clone());
        self.sent.push_back((number, slot, i));
        if self.sent.len() > 200 {
            self.sent.pop_front();
        }
    }

    /// The page says that something the mouse did was for one of its frames.
    fn pass(&mut self, slot: u64, n: u64, id: u64) {
        let Some(at) = self.sent.iter().position(|s| s.0 == n && s.1 == slot) else { return };
        let Some((.., mut i)) = self.sent.remove(at) else { return };
        let Some(f) = self.all.get_mut(&id).filter(|f| f.up == slot) else { return };
        let (Some(p), Some(r)) = (f.places.first(), self.roots.get_mut(&f.tab)) else { return };
        // Where that is follows from the picture, not from what the page says.
        let (dx, dy) = (p.area.x0 as f32 / r.scale, p.area.y0 as f32 / r.scale);
        match &mut i {
            TabInput::Mouse { kind, x, y, .. } => {
                (*x, *y) = (*x - dx, *y - dy);
                if *kind == MouseKind::Down {
                    f.touched = Some(Instant::now());
                }
            }
            TabInput::Wheel { x, y, .. } => {
                (*x, *y) = (*x - dx, *y - dy);
                f.wheel = Some(Instant::now());
            }
            _ => return,
        }
        let (tab, old) = (f.tab, r.hover.replace(id));
        if let Some(o) = old.filter(|o| *o != id && self.around(id).iter().all(|a| a.0 != *o)) {
            self.tell_left(o);
        }
        debug_assert!(self.roots.contains_key(&tab));
        self.send_mouse(id, i);
    }

    fn tell_left(&self, id: u64) {
        let (kind, modifiers) = (MouseKind::Leave, Default::default());
        self.tell(id, TabInput::Mouse { n: 0, kind, x: -1.0, y: -1.0, button: 0, modifiers });
    }

    fn left(&mut self, tab: u64, slot: u64, id: u64) {
        if self.all.get(&id).is_some_and(|f| f.up == slot) {
            self.tell_left(id);
            if let Some(r) = self.roots.get_mut(&tab) {
                r.hover = Some(slot).filter(|s| *s >= FIRST);
            }
        }
    }

    fn leave(&mut self, tab: u64) {
        if let Some(id) = self.roots.get_mut(&tab).and_then(|r| r.hover.take()) {
            self.tell_left(id);
        }
    }

    /// Tells a frame, and the pages around it, that it has the whole screen.
    pub fn set_full(&mut self, id: u64, on: bool) {
        let mut at = Some(id);
        self.tell(id, TabInput::Fullscreen(on));
        while let Some(f) = at.and_then(|id| self.all.get(&id)) {
            self.tell(f.up, TabInput::FrameFull(f.number, on));
            at = Some(f.up);
        }
    }

    // ---- Pictures ----

    /// A page has drawn, and says where its frames are.
    pub fn holes(&mut self, slot: u64, holes: &[Hole]) {
        let mut fit = Vec::new();
        for (id, f) in self.all.iter_mut().filter(|(_, f)| f.up == slot) {
            let sane = |p: &Place| {
                let all = [p.area.x0, p.area.y0, p.area.x1, p.area.y1];
                all.iter().all(|v| v.abs() < 1 << 24) && !p.area.is_empty()
            };
            let place =
                |(order, h): (usize, &Hole)| Place { area: rect(h.area), clip: rect(h.clip), below: h.below, order };
            let own = holes.iter().enumerate().filter(|(_, h)| h.frame == *id);
            let new: Vec<Place> = own.map(place).filter(sane).take(16).collect();
            let size = |p: &[Place]| p.first().map(|p| (p.area.x1 - p.area.x0, p.area.y1 - p.area.y0));
            if size(&new) != size(&f.places) || !new.is_empty() && f.picture.is_none() {
                fit.push(*id);
            }
            f.places = new;
        }
        fit.into_iter().for_each(|id| self.fit(id));
    }

    /// The page in a frame has drawn. Returns the tab to be drawn again.
    pub fn frame(&mut self, site: u64, id: u64, doc: u64, d: &Drawn) -> Option<u64> {
        let Drawn { buffer, half, holes, clear } = *d;
        let tab = self.tab_of(site, id, doc)?;
        let f = self.all.get_mut(&id)?;
        if f.picture.as_ref().is_none_or(|p| p.id != buffer) || half > 1 {
            return None;
        }
        f.front = Some(half);
        if std::mem::replace(&mut f.clear, clear) != clear {
            let (up, number) = (f.up, f.number);
            self.tell(up, TabInput::FrameClear(number, clear));
        }
        self.tell(id, TabInput::Shown);
        self.holes(id, holes);
        Some(tab)
    }

    /// Title, cursor and so on of the page in a frame.
    pub fn set_look(&mut self, site: u64, id: u64, doc: u64, look: Look) -> Option<u64> {
        let tab = self.tab_of(site, id, doc)?;
        let link = look.link.map(|l| l.chars().take(500).collect());
        self.all.get_mut(&id)?.look = Look { link, title: String::new(), ..look };
        Some(tab)
    }

    /// Whether other processes draw parts of this page.
    pub fn has_places(&self, slot: u64) -> bool {
        self.all.values().any(|f| f.up == slot && !f.places.is_empty())
    }

    /// Puts the pictures of the frames into that of the page around. `to` is
    /// `width` wide, and the page begins at `at`.
    pub fn compose(&self, slot: u64, to: &mut [u32], width: i32, at: (i32, i32), clip: Rect, clear: bool) {
        let all = self.all.iter().filter(|(_, f)| f.up == slot);
        let mut all: Vec<_> = all.flat_map(|(id, f)| f.places.iter().map(move |p| (id, f, p))).collect();
        // The uppermost first: where it is, nothing below can be seen any more.
        all.sort_by_key(|a| Reverse(a.2.order));
        for (id, f, p) in all {
            let clip = p.clip.moved(at.0, at.1).intersect(clip).intersect(p.area.moved(at.0, at.1));
            let clip = clip.intersect(Rect { x0: 0, y0: 0, x1: width, y1: to.len() as i32 / width.max(1) });
            if clip.is_empty() {
                continue;
            }
            let (w, h) = (clip.x1 - clip.x0, clip.y1 - clip.y0);
            let mut own = vec![0u32; w as usize * h as usize];
            if let (Some(picture), Some(half)) = (&f.picture, f.front) {
                let origin = (p.area.x0 + at.0 - clip.x0, p.area.y0 + at.1 - clip.y0);
                let area = Rect::new(origin.0, origin.1, picture.width as i32, picture.height as i32);
                picture.copy_from(half, &mut own, w, area);
                self.compose(*id, &mut own, w, origin, Rect::new(0, 0, w, h), false);
            }
            for y in 0..h {
                let row = ((clip.y0 + y) * width + clip.x0) as usize;
                let to = &mut to[row..row + w as usize];
                let from = &own[(y * w) as usize..((y + 1) * w) as usize];
                to.iter_mut().zip(from).for_each(|(t, f)| *t = between(*t, *f, p.below));
            }
        }
        if clear {
            for y in clip.y0.max(0)..clip.y1 {
                let row = (y * width) as usize;
                let Some(row) = to.get_mut(row + clip.x0.max(0) as usize..row + clip.x1.min(width) as usize) else {
                    return;
                };
                row.iter_mut().for_each(|p| *p &= 0x00FF_FFFF);
            }
        }
    }
}

/// Lays a pixel of a frame between what the page around has below and above of
/// it. The upper bits of `page` say how much of it is above; see
/// [`fastshark_engine::paint::Place::below`] for the rest.
fn between(page: u32, frame: u32, below: Option<u32>) -> u32 {
    let (above, inside) = (page >> 24, frame >> 24);
    if above == 255 {
        return page;
    }
    let ch = |shift: u32| {
        let (p, f) = (page >> shift & 255, frame >> shift & 255);
        let v = match below {
            Some(b) => p + ((f + (b >> shift & 255) * (255 - inside) / 255).min(255) * (255 - above) + 127) / 255,
            // Not exact where something half transparent is above.
            None => ((f + p * (255 - inside) / 255).min(255) * (255 - above) + p * above + 127) / 255,
        };
        v.min(255) << shift
    };
    0xFF00_0000 | ch(16) | ch(8) | ch(0)
}

/// Loads a page for a frame and finds out where it belongs.
fn fetch(
    sites: &Sites,
    id: u64,
    to: &Navigation,
    text: Option<String>,
    limits: Limits,
    around: &[Url],
    top: &Url,
) -> Result<Came, String> {
    let Some(up) = around.first() else { return Err("nincs oldal a keret körül".into()) };
    let partition = cookies::partition(top);
    let document = match text {
        Some(t) => {
            // Its addresses are meant as in the page around.
            let base = up.as_str().replace('&', "&amp;").replace('"', "&quot;");
            let nowhere = Url::parse("about:srcdoc").map_err(|e| e.to_string())?;
            internal::written(&nowhere, format!("<!doctype html><base href=\"{base}\">{t}"))
        }
        None => {
            let from_web = matches!(up.scheme(), "http" | "https");
            let known = matches!(to.url.scheme(), "http" | "https" | "data") || to.url.scheme() == "file" && !from_web;
            if !known || up.scheme() == "https" && to.url.scheme() == "http" {
                return Err("tiltott cím".into());
            }
            let same = sites::key(&to.url) == sites::key(top);
            let guest = (!same).then(|| Guest { of: partition.clone(), alone: false });
            let served = if limits.alone || to.post.is_some() { None } else { sites.serve(&to.url, id, guest) };
            if let Some(d) = served {
                return place(sites, id, d, limits, up, top, partition);
            }
            match page::request_for(&sites.engine.net, to, Some(&partition)) {
                Ok(r) if !may_be_framed((&r.framing, &r.rules.0), &r.url, around) => internal::written(
                    &r.url,
                    page::error_html(&r.url, "Ez az oldal nem engedi, hogy más oldalak megmutassák."),
                ),
                Ok(r) => {
                    let body = Arc::new(Blob(r.body));
                    let (url, content_type) = (r.url, r.content_type);
                    Arrived {
                        url,
                        posted: r.posted,
                        status: r.status,
                        content_type,
                        body,
                        rules: r.rules,
                        apart: false,
                    }
                }
                Err(e) => internal::written(&to.url, page::error_html(&to.url, &e.to_string())),
            }
        }
    };
    place(sites, id, document, limits, up, top, partition)
}

/// Finds the process for a page in a frame.
fn place(
    sites: &Sites,
    id: u64,
    document: Arrived,
    limits: Limits,
    up: &Url,
    top: &Url,
    partition: String,
) -> Result<Came, String> {
    if !limits.alone && sites::origin(&document.url) == sites::origin(up) {
        return Ok(Came::Here(document));
    }
    let opaque = !matches!(document.url.scheme(), "http" | "https");
    let alone = limits.alone || opaque;
    let same = sites::key(&document.url) == sites::key(top) && !alone;
    let guest = (!same).then_some(Guest { of: partition, alone });
    let site = sites.get_for(if opaque { up } else { &document.url }, id, guest)?;
    Ok(Came::There(document, site))
}

/// Whether a page lets others show it in a frame: `X-Frame-Options`, and
/// `frame-ancestors` in `Content-Security-Policy`, which goes first.
fn may_be_framed((options, policies): (&str, &str), url: &Url, around: &[Url]) -> bool {
    let mut ruled = false;
    for policy in policies.split(',') {
        let rule = policy.split(';').find_map(|d| {
            let mut words = d.split_ascii_whitespace();
            words.next().filter(|n| n.eq_ignore_ascii_case("frame-ancestors"))?;
            Some(words.collect::<Vec<_>>())
        });
        let Some(all) = rule else { continue };
        ruled = true;
        if !around.iter().all(|a| all.iter().any(|s| matches_source(s, a, url))) {
            return false;
        }
    }
    if ruled {
        return true;
    }
    let mut all = options.split(',').map(|o| o.trim().to_ascii_lowercase());
    all.all(|o| match o.as_str() {
        "deny" => false,
        "sameorigin" => around.iter().all(|a| a.origin() == url.origin()),
        _ => true,
    })
}

/// Whether one of the sources in a policy means this page.
fn matches_source(source: &str, page: &Url, own: &Url) -> bool {
    let source = source.to_ascii_lowercase();
    match source.as_str() {
        "*" => return matches!(page.scheme(), "http" | "https"),
        "'self'" => return page.origin() == own.origin(),
        "'none'" => return false,
        _ => {}
    }
    if let Some(scheme) = source.strip_suffix(':') {
        return page.scheme() == scheme;
    }
    let (scheme, rest) = source.split_once("://").map_or((None, source.as_str()), |(s, r)| (Some(s), r));
    let rest = rest.split('/').next().unwrap_or_default();
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    // The safe kind of an address is as good.
    let scheme = scheme.unwrap_or(own.scheme());
    let is_scheme = page.scheme() == scheme || scheme == "http" && page.scheme() == "https";
    let have = page.host_str().unwrap_or_default().to_ascii_lowercase();
    let is_host = match host.strip_prefix("*.") {
        Some(domain) => have.strip_suffix(domain).is_some_and(|h| h.ends_with('.')),
        None => have == host,
    };
    let is_port = match port {
        Some("*") => true,
        Some(p) => page.port_or_known_default().is_some_and(|q| q.to_string() == p),
        None => page.port().is_none(),
    };
    is_scheme && is_host && is_port
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_may_show_a_page() {
        let u = |s: &str| Url::parse(s).expect("url");
        let may = |options: &str, policy: &str, around: &[&str]| {
            let around: Vec<Url> = around.iter().map(|a| u(a)).collect();
            may_be_framed((options, policy), &u("https://video.hu/x"), &around)
        };
        assert!(may("", "", &["https://a.hu/"]));
        assert!(!may("DENY", "", &["https://video.hu/"]));
        assert!(may("sameorigin", "", &["https://video.hu/"]) && !may("SAMEORIGIN", "", &["https://a.hu/"]));
        assert!(!may("SAMEORIGIN", "", &["https://video.hu/", "https://a.hu/"]));
        let policy = "default-src x; frame-ancestors 'self' https://*.jo.hu b.hu:8080";
        assert!(may("deny", policy, &["https://www.jo.hu/"]) && !may("", policy, &["https://jo.hu/"]));
        assert!(!may("", policy, &["https://rossz.hu/?.jo.hu"]) && !may("", policy, &["http://www.jo.hu/"]));
        assert!(may("", policy, &["https://b.hu:8080/"]) && !may("", policy, &["https://b.hu/"]));
        assert!(!may("", "frame-ancestors 'none'", &["https://video.hu/"]));
        assert!(!may("", "frame-ancestors *, frame-ancestors 'self'", &["https://a.hu/"]));
    }

    /// Only pages that have opened each other may reach each other, and only
    /// the page that opened a window can name it.
    #[test]
    fn who_knows_whom() {
        let settings = sites::Settings { isolate: false, console: false, patient: false };
        let engine = Arc::new(fastshark_engine::Engine::new(0));
        let mut f = Frames::new(Arc::new(Sites::new(engine, settings, Arc::new(|_| {}))));
        f.is_popup(2, 1, 10, 0, 1, "a".into());
        f.is_popup(3, 2, 20, 0, 1, String::new());
        f.is_popup(5, 4, 40, 0, 1, String::new());
        assert!(f.are_acquainted(1, 1) && f.are_acquainted(1, 3) && f.are_acquainted(3, 1));
        assert!(!f.are_acquainted(1, 4) && !f.are_acquainted(3, 5) && !f.are_acquainted(6, 1));
        assert_eq!((f.meant(1, 10, POPUP + 1), f.meant(2, 20, POPUP + 1)), (Some(2), Some(3)));
        // Another document in the same tab, another tab, another number.
        assert_eq!(
            (f.meant(1, 11, POPUP + 1), f.meant(4, 10, POPUP + 1), f.meant(1, 10, POPUP + 2)),
            (None, None, None)
        );
        assert_eq!((f.ended(2), f.has_opener(2), f.has_opener(3)), (Some(1), false, false));
        assert!(!f.are_acquainted(1, 3) && f.are_acquainted(4, 5));
    }

    #[test]
    fn pixels_between() {
        // Nothing above: an opaque frame hides the page, a clear one shows it.
        assert_eq!(between(0x0011_2233, 0xFF44_5566, None), 0xFF44_5566);
        assert_eq!(between(0x0011_2233, 0, None), 0xFF11_2233);
        assert_eq!(between(0, 0, Some(0x0011_2233)), 0xFF11_2233);
        for below in [None, Some(0)] {
            assert_eq!(between(0xFF11_2233, 0xFF44_5566, below), 0xFF11_2233);
        }
        // Half of something black above of white.
        assert_eq!(between(0x8000_0000, 0xFFFF_FFFF, Some(0)) & 0xFF, 127);
        assert_eq!(between(0x8000_0000, 0, Some(0x00FF_FFFF)) & 0xFF, 127);
    }
}
