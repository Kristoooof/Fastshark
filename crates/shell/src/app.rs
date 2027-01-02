//! The window: events in, pixels out. Sleeps whenever nothing happens.

pub mod tools;

use crate::chrome::{self, Chrome, Hit, Overlays};
use crate::frames::{self, Drawn, Frames, Wanted};
use crate::freeze::{self, Still};
use crate::history::Visit;
use crate::internal;
use crate::menu::{self, Act, Menu};
use crate::os;
use crate::picker;
use crate::profile::Profile;
use crate::proto::{Cursor, Frozen, Given, Held, Hold, Look, Open, TabEvent, TabInput, ToBrowser, ToSite, Under};
use crate::share::{self, Share};
use crate::sites::{self, Screen, Settings, Site, Sites, What};
use crate::small::{self, SmallWindow};
use crate::tab::{Arrived, Asked, Dialog, TAB, Tab, kinds};
use fastshark_engine::capture::{self, Why};
use fastshark_engine::css::color::Color;
use fastshark_engine::downloads::Download;
use fastshark_engine::net::Seal;
use fastshark_engine::paint::{Canvas, Parts, Rect};
use fastshark_engine::script::frames::NEWEST;
use fastshark_engine::script::{Clip, DialogKind, MouseKind, Small};
use fastshark_engine::session::{self, Modifiers, TextField};
use fastshark_engine::{Engine, Error, Navigation, Url, Viewport, page};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU32;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Fullscreen, Theme, Window, WindowId};

/// After this long without an answer the user may stop a page.
const PATIENCE: Duration = Duration::from_secs(8);
/// Longer addresses are refused, like in other browsers.
const MAX_ADDRESS: usize = 2 << 20;
/// Cookies and the like are written this long after a change.
const SAVE_AFTER: Duration = Duration::from_secs(2);
/// The mouse has to rest on a tab for so long until its use of memory is shown.
const TIP_AFTER: Duration = Duration::from_secs(2);
/// A new page has this long to draw itself before the window turns white.
const GRACE: Duration = Duration::from_millis(150);

enum Event {
    /// A document is here, and the process it belongs to is running.
    Arrived {
        tab: u64,
        load: u64,
        document: Arrived,
        site: Result<Arc<Site>, String>,
    },
    /// The address led to a file instead of a page.
    Downloading {
        tab: u64,
        load: u64,
        file: Arc<Download>,
    },
    Site(sites::Event),
    /// A page was packed, and its film is at this second.
    Packed {
        tab: u64,
        kept: Option<Box<freeze::Kept>>,
        film: f32,
    },
    /// Something is being saved, or not.
    Saving(Result<Arc<Download>, String>),
    /// The user has chosen files for this document in a tab or frame.
    Picked {
        page: (u64, u64),
        files: Result<Vec<Given>, String>,
    },
    /// The same for files that were dropped at a place in a tab.
    Dropped {
        page: (u64, u64),
        at: (f32, f32),
        files: Result<Vec<Given>, String>,
    },
    /// The user has started Fastshark again, perhaps with these addresses.
    Called(Vec<Url>),
}

/// Searching in the page.
#[derive(Default)]
struct Find {
    field: TextField,
}

/// The box in the corner.
enum Notice {
    Text(String, String),
    Download(Arc<Download>),
}

/// The process with the film, the page or frame, its tab, and the size.
type SmallWish = (Arc<Site>, (u64, u64), u64, (u32, u32));
type Surface = softbuffer::Surface<OwnedDisplayHandle, Arc<Window>>;

struct App {
    /// The inspector, if it is open.
    tools: Option<tools::Tools>,
    engine: Arc<Engine>,
    sites: Arc<Sites>,
    screen: Screen,
    /// The same for tabs that somebody sees who is not at this window.
    seats: HashMap<u64, Screen>,
    shares: Vec<Share>,
    /// The processes of those with sound.
    heard: Vec<Arc<Site>>,
    /// Pages in frames that other processes make.
    frames: Frames,
    profile: Arc<Profile>,
    proxy: EventLoopProxy<Event>,
    context: softbuffer::Context<OwnedDisplayHandle>,
    window: Option<(Arc<Window>, Surface)>,
    /// A film in a window of its own, and one that wants it.
    small: Option<SmallWindow>,
    small_wanted: Option<SmallWish>,
    /// The user has just asked for it here.
    small_asked: Option<Instant>,
    /// The page or frame that the menu is about.
    menu_from: u64,
    /// Tabs that their pages want to be closed.
    shut: Vec<u64>,
    /// Pages that the user may mean by what is typed as address, how they are
    /// shown, and the one that was chosen with the keyboard.
    suggested: (Vec<Visit>, Vec<(String, String)>, Option<usize>),
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    address: TextField,
    modifiers: ModifiersState,
    mouse: PhysicalPosition<f64>,
    hover: Hit,
    cursor: CursorIcon,
    /// The left button went down on the page and is still held.
    pressed: bool,
    /// When the tab that is shown was chosen, or got a new page.
    since: Instant,
    find: Option<Find>,
    notice: Option<Notice>,
    notice_until: Option<Instant>,
    /// Reloading this tab once more sends the form again.
    resend: Option<u64>,
    /// Addresses of closed tabs, for reopening them.
    closed: Vec<Url>,
    /// The scroll bar is held.
    dragging: bool,
    /// Where the mouse began to select in the address bar.
    marking: Option<usize>,
    /// The tab that the mouse holds, and where it began.
    held: Option<(u64, f64)>,
    /// The menu of the right mouse button.
    menu: Option<Menu>,
    /// Files that were let go over the window; each comes for itself.
    dropped: Vec<std::path::PathBuf>,
    /// The window for choosing files is open.
    choosing: bool,
    zoom: f32,
    clipboard: Option<arboard::Clipboard>,
    /// Tab, size and scale that a page was told last.
    told: Option<(u64, Viewport, f32)>,
    was_stuck: bool,
    save_at: Option<Instant>,
    /// Told the user that the system does not confine the pages.
    warned: bool,
    exit_at: Option<Instant>,
    /// Tab and document that have the whole screen, and whether the page
    /// asked for it.
    full: Option<(u64, u64, bool)>,
    /// The frame of it that asked.
    full_frame: Option<u64>,
    /// More than `film` has to be drawn.
    whole: Cell<bool>,
    /// The parts of the page that changed since the last time.
    changed: Parts,
    /// When everything was drawn last.
    /// Whether the next picture was asked for here.
    asked: Cell<bool>,
    /// What the last picture showed around the page.
    looks: chrome::Looks,
    /// The screen is kept on.
    awake: bool,
    /// The keyboard belongs to the window.
    has_keyboard: bool,
    /// Keys that the page may use first, with their numbers.
    keys: VecDeque<(u32, Instant, Key)>,
    next_key: u32,
    /// The one that is being pressed.
    pressed_key: Option<session::Key>,
    /// Tabs in the background are frozen after this time.
    freeze_after: Option<Duration>,
    /// Tab and document that are being frozen, and since when.
    freezing: Option<(u64, u64, Instant)>,
    /// The picture of the frozen tab that is shown.
    still: Option<Still>,
    /// The tab under the mouse, and since when.
    resting: Option<(u64, Instant)>,
    /// What is written below it, and when that was found out.
    tip: Option<(u64, String, Instant)>,
    failure: Option<String>,
}

pub fn run(
    engine: Engine,
    settings: Settings,
    profile: Profile,
    urls: Vec<Url>,
    freeze_after: Option<Duration>,
    exit_after: Option<f32>,
) -> Result<(), String> {
    // Missing system libraries make this panic on Linux instead of returning an error.
    let event_loop = std::panic::catch_unwind(|| EventLoop::<Event>::with_user_event().build())
        .map_err(|_| "hiányzik egy rendszerkönyvtár. Debian és Ubuntu alatt: sudo apt install libxkbcommon-x11-0")?
        .map_err(|e| format!("nincs grafikus felület: {e}"))?;
    let context = softbuffer::Context::new(event_loop.owned_display_handle()).map_err(|e| e.to_string())?;
    let proxy = event_loop.create_proxy();
    // The proxy is not `Sync` on every platform.
    let wake = Mutex::new(proxy.clone());
    let sink = move |e| {
        if let Ok(p) = wake.lock() {
            let _ = p.send_event(Event::Site(e));
        }
    };
    if let Some(dir) = profile.own_dir() {
        let wake = Mutex::new(proxy.clone());
        crate::os::listen(dir, move |t| {
            let urls = t.lines().filter_map(|l| Url::parse(l).ok()).take(50).collect();
            if let Ok(p) = wake.lock() {
                let _ = p.send_event(Event::Called(urls));
            }
        });
    }
    let engine = Arc::new(engine);
    let sites = Sites::new(engine.clone(), settings, Arc::new(sink));
    let sites = Arc::new(sites);
    let mut app = App {
        engine,
        frames: Frames::new(sites.clone()),
        sites,
        screen: Screen::default(),
        seats: HashMap::new(),
        shares: Vec::new(),
        heard: Vec::new(),
        profile: Arc::new(profile),
        proxy,
        context,
        window: None,
        small: None,
        small_wanted: None,
        small_asked: None,
        menu_from: 0,
        shut: Vec::new(),
        suggested: Default::default(),
        tabs: Vec::new(),
        active: 0,
        next_id: 0,
        address: TextField::default(),
        modifiers: ModifiersState::empty(),
        mouse: PhysicalPosition::new(-1.0, -1.0),
        hover: Hit::Nothing,
        cursor: CursorIcon::Default,
        pressed: false,
        since: Instant::now(),
        find: None,
        notice: None,
        notice_until: None,
        resend: None,
        closed: Vec::new(),
        dragging: false,
        marking: None,
        held: None,
        menu: None,
        dropped: Vec::new(),
        choosing: false,
        zoom: 1.0,
        clipboard: None,
        told: None,
        was_stuck: false,
        save_at: None,
        warned: false,
        exit_at: exit_after.map(|s| Instant::now() + Duration::from_secs_f32(s)),
        full: None,
        full_frame: None,
        whole: Cell::new(true),
        changed: Parts::default(),
        asked: Cell::new(false),
        looks: chrome::Looks::default(),
        awake: false,
        has_keyboard: true,
        keys: VecDeque::new(),
        next_key: 0,
        pressed_key: None,
        freeze_after,
        freezing: None,
        still: None,
        resting: None,
        tip: None,
        failure: None,
        tools: None,
    };
    if urls.is_empty() && app.profile.prefs().restores && app.profile.has_before() {
        app.restore();
    } else {
        let urls = if urls.is_empty() { vec![internal::start_url()] } else { urls };
        for u in urls {
            app.open_tab(u.into(), true);
        }
        app.activate(0);
    }
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    app.save_all();
    app.engine.net.downloads.stop();
    app.failure.map_or(Ok(()), Err)
}

impl App {
    /// How long a tab in the background goes on.
    fn freeze_after(&self) -> Duration {
        self.freeze_after.unwrap_or_else(|| self.profile.prefs().rest_after())
    }

    /// The user has seen a page.
    fn note_visit(&self, url: &Url) {
        if self.profile.prefs().keeps_history {
            self.profile.history().add(url, fastshark_engine::time::now());
        }
    }

    fn save_all(&self) {
        self.profile.save(&self.engine);
        self.profile.save_tabs(self.tabs.iter().filter_map(Tab::url).filter(|u| u.scheme() != "fastshark"));
    }

    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn chrome(&self) -> Option<Chrome> {
        let (w, _) = self.window.as_ref()?;
        let size = w.inner_size();
        Some(Chrome {
            width: size.width as i32,
            height: size.height as i32,
            scale: w.scale_factor() as f32,
            full: self.full.is_some(),
            below: self.tools_height(size.height as f32, w.scale_factor() as f32, chrome::HEIGHT),
        })
    }

    /// Device pixels per CSS pixel.
    fn page_scale(&self) -> f32 {
        self.window.as_ref().map_or(1.0, |(w, _)| w.scale_factor() as f32) * self.zoom
    }

    fn viewport(&self) -> Viewport {
        let k = self.page_scale();
        match self.chrome() {
            Some(c) => {
                let a = c.page_area();
                Viewport { width: ((a.x1 - a.x0) as f32 / k).max(1.0), height: ((a.y1 - a.y0) as f32 / k).max(1.0) }
            }
            None => Viewport { width: 1180.0, height: 720.0 },
        }
    }

    /// All of the window looks different.
    fn redraw(&self) {
        self.whole.set(true);
        self.request_redraw();
    }

    /// Something around the page may look different, or there is another
    /// page; `draw` finds out.
    fn look_again(&self) {
        self.request_redraw();
    }

    fn request_redraw(&self) {
        self.asked.set(true);
        if let Some((w, _)) = &self.window {
            w.request_redraw();
        }
    }

    fn tab(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    // ---- Navigation ----

    fn open_tab(&mut self, to: Navigation, activate: bool) {
        let id = self.next();
        let mut tab = Tab::new(id);
        tab.push(to);
        tab.rest_at = Some(Instant::now() + self.freeze_after());
        self.tabs.push(tab);
        let index = self.tabs.len() - 1;
        self.load(index, false);
        if activate {
            self.activate(index);
        }
    }

    /// Brings back the tabs of the last time. Each is loaded when it is seen
    /// for the first time.
    fn restore(&mut self) {
        let first = self.tabs.len();
        for url in self.profile.take_before() {
            let mut tab = Tab::new(self.next());
            tab.push(url.into());
            self.tabs.push(tab);
        }
        if self.tabs.len() > first {
            self.activate(first);
        }
    }

    fn activate(&mut self, index: usize) {
        let rest = Instant::now() + self.freeze_after();
        if let Some(t) = self.tabs.get_mut(self.active).filter(|_| index != self.active) {
            t.rest_at = Some(rest);
            if !self.shares.iter().any(|s| s.tab == t.id) {
                t.tell_both(TabInput::Visible(false));
                self.frames.set_visible(t.id, false);
            }
        }
        self.active = index.min(self.tabs.len() - 1);
        self.menu = None;
        if self.tab().is_unopened() {
            self.load(self.active, false);
        }
        self.tab().rest_at = None;
        self.still = None;
        let (viewport, scale) = (self.viewport(), self.page_scale());
        self.tab().tell_both(TabInput::Viewport(viewport, scale));
        self.tab().tell_both(TabInput::Visible(true));
        let id = self.tab().id;
        self.frames.set_scale(id, scale);
        self.frames.set_visible(id, true);
        (self.pressed, self.since) = (false, Instant::now());
        self.show_address();
        self.look_again();
    }

    fn show_address(&mut self) {
        let text = match self.tab().url() {
            Some(u) if u.as_str() != internal::START => u.to_string(),
            _ => String::new(),
        };
        self.address.set(&text);
        self.suggested = Default::default();
        if text.is_empty() {
            self.address.focus();
        }
        self.show_title();
    }

    fn show_title(&self) {
        if let Some((w, _)) = &self.window {
            w.set_title(&format!("{} – Fastshark", self.tabs[self.active].title()));
        }
    }

    fn close_tab(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        let tab = self.tabs.remove(index);
        for s in tab.site.iter().chain(tab.opening.as_ref().map(|(s, _)| s)) {
            s.send(ToSite::Close { tab: tab.id });
        }
        self.sites.forget_tab(tab.id);
        if self.tools.as_ref().is_some_and(|t| t.of == tab.id) {
            self.close_tools();
        }
        self.unshare(tab.id);
        let by = self.frames.ended(tab.id);
        if let Some(u) = tab.url().filter(|u| u.as_str() != internal::START) {
            self.closed.push(u.clone());
        }
        if self.tabs.is_empty() {
            event_loop.exit();
            return;
        }
        // Back to the page that had opened it.
        let by = by.filter(|_| index == self.active).and_then(|b| self.tabs.iter().position(|t| t.id == b));
        if index < self.active || self.active == self.tabs.len() {
            self.active -= 1;
        }
        self.activate(by.unwrap_or(self.active));
    }

    fn navigate(&mut self, to: Navigation) {
        let url = to.url.clone();
        let current = self.tab();
        // Only the fragment differs: scroll instead of loading.
        let same = |a: &Url, b: &Url| {
            let strip = |u: &Url| {
                let mut u = u.clone();
                u.set_fragment(None);
                u
            };
            url_has_fragment(b) && strip(a) == strip(b)
        };
        if let (Some(old), Some(_)) = (current.url().cloned(), &current.site)
            && to.post.is_none()
            && same(&old, &url)
        {
            // Still the same page, even if a form led to it.
            current.same_page(to, 0, false, Default::default());
            let key = current.history[current.position].saved.key.clone();
            current.tell(TabInput::Went { url: url.clone(), key, scroll: None });
            self.show_address();
            return;
        }
        self.tab().push(to);
        self.show_address();
        self.load(self.active, false);
    }

    fn go(&mut self, step: isize) {
        if self.tab().go(step).is_none() {
            return;
        }
        self.show_address();
        let t = self.tab();
        let e = &t.history[t.position];
        if e.document != 0 && e.document == t.document && t.site.is_some() {
            // Still the same page.
            let (url, key, scroll) = (e.to.url.clone(), e.saved.key.clone(), Some(e.scroll));
            t.loading = None;
            t.tell(TabInput::Went { url, key, scroll });
            self.look_again();
            return;
        }
        self.revisit();
    }

    /// Loads the current entry of the history again.
    fn revisit(&mut self) {
        let load = self.next();
        let t = self.tab();
        match t.history[t.position].answer.clone() {
            // Going back must not send a form again.
            Some(document) => {
                t.loading = Some(load);
                let id = t.id;
                let site = self.sites.get(&document.url, id);
                self.arrived(id, load, document, site);
            }
            None => self.load(self.active, false),
        }
    }

    fn load(&mut self, index: usize, reload: bool) {
        let load = self.next();
        let tab = &mut self.tabs[index];
        let Some(entry) = tab.history.get(tab.position) else { return };
        let to = Navigation { reload, ..entry.to.clone() };
        if reload {
            tab.leaves(3);
        }
        tab.loading = Some(load);
        tab.refresh = None;
        if let Some((s, _)) = tab.opening.take() {
            s.send(ToSite::Cancel { tab: tab.id });
        }
        if matches!(self.notice, Some(Notice::Text(..))) {
            (self.notice, self.notice_until, self.resend) = (None, None, None);
        }
        let (sites, profile, proxy, id) = (self.sites.clone(), self.profile.clone(), self.proxy.clone(), tab.id);
        let work = move || {
            // Most often the document belongs to this process; it can start
            // while the server is thinking.
            let early = sites.get(&to.url, id);
            let fetch =
                std::panic::AssertUnwindSafe(|| internal::fetch(&sites, &profile, &to, id, early.as_deref().ok()));
            let document = match std::panic::catch_unwind(fetch) {
                Ok(Ok(d)) => d,
                Ok(Err(Error::Download(file))) => {
                    let _ = proxy.send_event(Event::Downloading { tab: id, load, file });
                    return;
                }
                Ok(Err(Error::Failed(why))) => internal::written(&to.url, page::error_html(&to.url, &why)),
                Err(_) => {
                    let why = "Belső hiba történt az oldal letöltése közben.";
                    internal::written(&to.url, page::error_html(&to.url, why))
                }
            };
            let site = if sites::key(&document.url) == sites::key(&to.url) && early.as_ref().is_ok_and(|s| !s.is_gone())
            {
                early
            } else {
                sites.get(&document.url, id)
            };
            let _ = proxy.send_event(Event::Arrived { tab: id, load, document, site });
        };
        if !sites::with_stack("load", work) {
            tab.loading = None;
        }
        self.look_again();
    }

    fn waiting_tab(&self, id: u64, load: u64) -> Option<usize> {
        // Otherwise closed, or navigated elsewhere in the meantime.
        self.tabs.iter().position(|t| t.id == id && t.loading == Some(load))
    }

    /// Hands the document to the process that makes a page of it.
    fn arrived(&mut self, id: u64, load: u64, document: Arrived, site: Result<Arc<Site>, String>) {
        if id == tools::TAB {
            return self.tools_arrived(load, document, site);
        }
        let Some(index) = self.waiting_tab(id, load) else { return };
        let (viewport, scale) = (self.viewport(), self.page_scale());
        let visible = index == self.active || self.is_shared(id);
        let tab = &mut self.tabs[index];
        let site = match site {
            Ok(s) if !s.is_gone() => s,
            other => {
                tab.loading = None;
                self.crashed_tab(index);
                if let Err(why) = other {
                    self.say("Az oldal nem nyitható meg", &why);
                }
                return;
            }
        };
        let entry = &tab.history[tab.position];
        let mut url = document.url.clone(); // after redirects
        if url.fragment().is_none() {
            url.set_fragment(entry.to.url.fragment());
        }
        let kept = tab.frozen.as_ref().map(|k| k.done(entry.document, &url)).unwrap_or_default();
        let open = Open {
            tab: id,
            doc: load,
            url,
            posted: document.posted,
            status: document.status,
            content_type: document.content_type.clone(),
            body: document.body.clone(),
            rules: document.rules.clone(),
            viewport,
            scale,
            visible,
            scroll: entry.scroll,
            referrer: entry.to.referrer.clone(),
            history: tab.past(&document.url),
            scripts: true,
            tools: self.tools.as_ref().is_some_and(|t| t.of == id),
            kept,
            around: None,
            opener: self.frames.opener(id, &document.url, document.apart),
        };
        // Only answers to forms are needed again.
        let kept = if document.posted { document } else { Arrived { body: Arc::default(), ..document } };
        tab.opening = Some((site.clone(), kept));
        self.sites.open(&site, open);
    }

    /// The page is there and takes the place of the one before.
    fn opened(&mut self, site: u64, id: u64, doc: u64, scripted: bool) {
        let Some(index) = self.waiting_tab(id, doc) else { return };
        let shared = self.is_shared(id);
        let tab = &mut self.tabs[index];
        let Some((new, document)) = tab.opening.take_if(|(s, _)| s.id == site) else { return };
        tab.loading = None;
        self.frames.begin(id, &new, doc, &document.url, document.apart);
        self.frames.set_visible(id, index == self.active || shared);
        if let Some(old) = tab.site.replace(new.clone()).filter(|old| !Arc::ptr_eq(old, &new)) {
            old.send(ToSite::Close { tab: id });
        }
        tab.written = document.status == 0;
        let asks = (document.status == 401).then(|| self.engine.net.logins.take_question(&document.url)).flatten();
        let login = asks.map(|realm| login_dialog(&document.url, &realm));
        let entry = &mut tab.history[tab.position];
        // Its picture stays until the page has drawn itself.
        if tab.frozen.take().is_none_or(|k| k.document != entry.document) {
            self.still = self.still.take().filter(|s| s.tab != id);
        }
        let fragment = entry.to.url.fragment().map(str::to_string);
        entry.to.url = document.url.clone();
        if document.url.fragment().is_none() {
            entry.to.url.set_fragment(fragment.as_deref());
        }
        self.frames.moved(id, &entry.to.url);
        if document.posted {
            entry.answer = Some(document);
        } else {
            entry.to.post = None;
        }
        (tab.crashed, tab.dialog, tab.refresh, tab.awake) = (false, login, None, false);
        (tab.document, tab.scripted, tab.complete) = (doc, scripted, !scripted);
        tab.look = Look { scroll: entry.scroll, ..Look::default() };
        entry.state = 0;
        let start = entry.to.url.as_str() == internal::START;
        let visited = entry.to.url.clone();
        tab.is_here(doc);
        self.note_visit(&visited);
        self.tools_follow(id);
        if index == self.active {
            (self.pressed, self.since) = (false, Instant::now());
            if !self.address.focused || !start {
                self.show_address();
            }
            if let Some(f) = &self.find {
                let query = f.field.text.clone();
                let id = self.tab().id;
                self.frames.find(id, Some(query));
            }
        }
        self.look_again();
    }

    fn crashed_tab(&mut self, index: usize) {
        let tab = &mut self.tabs[index];
        tab.why = tab.site.as_ref().map(|s| s.why()).unwrap_or_default().replace('\n', " ");
        if !tab.why.is_empty() {
            let host = tab.url().and_then(|u| u.host_str()).unwrap_or_default().to_string();
            self.profile.note_crash(&host, &tab.why);
        }
        (tab.site, tab.opening, tab.loading) = (None, None, None);
        (tab.crashed, tab.dialog, tab.refresh, tab.frozen) = (true, None, None, None);
        // The process may have ended before anything was shown.
        tab.document = 0;
        let id = tab.id;
        self.frames.close(id);
        if index == self.active {
            self.pressed = false;
            self.show_address();
        }
        self.look_again();
    }

    /// A process has ended. Its tabs say so, all others go on.
    fn gone(&mut self, site: u64) {
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            let (shown, next) = (t.site.as_ref(), t.opening.as_ref().map(|(s, _)| s));
            if shown.into_iter().chain(next).any(|s| s.id == site) {
                self.crashed_tab(i);
            }
        }
        self.frames.gone(site);
        self.tools_gone(site);
        self.look_again();
    }

    fn message(&mut self, site: u64, m: ToBrowser) {
        match m {
            m @ (ToBrowser::Frame { tab: tools::TAB, .. }
            | ToBrowser::Look { tab: tools::TAB, .. }
            | ToBrowser::Event { tab: tools::TAB, .. }) => self.tools_message(site, m),
            ToBrowser::Frame { tab: frames::SMALL, buffer, half, .. } => {
                self.small.iter_mut().for_each(|s| s.frame(site, buffer, half));
            }
            ToBrowser::Event { tab, doc, event: TabEvent::Small(size) } => self.small_film(site, (tab, doc), size),
            ToBrowser::Event { tab, doc, event: TabEvent::SmallPaused(on) } => {
                if let Some(s) = self.small.as_mut().filter(|s| s.of == (tab, doc)) {
                    s.paused = on;
                    s.window.request_redraw();
                }
            }
            ToBrowser::Frame { tab, doc, buffer, half, holes, clear, .. } if tab >= frames::FIRST => {
                let of = self.frames.frame(site, tab, doc, &Drawn { buffer, half, holes: &holes, clear });
                if of == Some(self.tab().id) {
                    self.redraw();
                }
                self.shares.iter_mut().filter(|s| Some(s.tab) == of).for_each(Share::changed);
            }
            ToBrowser::Look { tab, doc, look } if tab >= frames::FIRST => {
                if self.frames.set_look(site, tab, doc, look) == Some(self.tab().id) {
                    self.update_hover();
                    self.redraw();
                }
            }
            ToBrowser::Port { port, parcel } => self.frames.port(site, port, parcel),
            ToBrowser::Grab { id, action: Some(Hold::Open(page, wish)) } => self.asks_to_grab(site, id, &page, wish),
            ToBrowser::Grab { .. } => self.look_again(),
            ToBrowser::Seek(url, exact) => self.seek(url, exact),
            ToBrowser::Frame { tab, doc, buffer, half, changed, holes, .. } => {
                if self.screen.frame(site, tab, doc, buffer, half) {
                    self.frames.holes(tab, &holes);
                    match changed {
                        Some(parts) => {
                            let safe = |v: i32| v.clamp(0, 1 << 16);
                            for ((x0, y0), (x1, y1)) in parts {
                                self.changed.add(Rect { x0: safe(x0), y0: safe(y0), x1: safe(x1), y1: safe(y1) });
                            }
                        }
                        None => self.changed.add(Rect::new(0, 0, 1 << 16, 1 << 16)),
                    }
                    self.request_redraw();
                } else if self.seats.get_mut(&tab).is_some_and(|s| s.frame(site, tab, doc, buffer, half)) {
                    self.frames.holes(tab, &holes);
                }
                self.shares.iter_mut().filter(|s| s.tab == tab).for_each(Share::changed);
            }
            ToBrowser::Look { tab, doc, look } => {
                let Some(index) = self.tab_of(site, tab, doc) else { return };
                let t = &mut self.tabs[index];
                let title = t.title();
                let safe = |v: f32| if v.is_finite() { v.clamp(0.0, 1e9) } else { 0.0 };
                t.look = Look {
                    title: short(&look.title, 500),
                    link: look.link.map(|l| short(&l, 500)),
                    scroll: safe(look.scroll),
                    height: safe(look.height),
                    across: (safe(look.across.0), safe(look.across.1)),
                    ..look
                };
                let renamed = t.title() != title;
                if renamed && let Some(u) = t.url() {
                    self.profile.history().name(u, &t.look.title);
                }
                if index == self.active {
                    if renamed {
                        self.show_title();
                    }
                    self.update_hover();
                    self.look_again();
                } else if renamed {
                    self.look_again();
                }
            }
            // Those in frames are not tabs: `frames` waits for them.
            ToBrowser::Event { tab, doc, event: TabEvent::Opened { scripted } } if tab < frames::FIRST => {
                self.opened(site, tab, doc, scripted);
            }
            ToBrowser::Event { tab, doc, event } => {
                for w in self.frames.event(site, tab, doc, event) {
                    self.wanted(site, (tab, doc), w);
                }
            }
            ToBrowser::Confined(false) if os::CONFINES && !std::mem::replace(&mut self.warned, true) => {
                self.say("Gyengébb védelem", "A rendszer nem engedte korlátozni az oldalak jogait.");
            }
            // The rest is not for the window.
            _ => {}
        }
    }

    /// A page wants to show a film in a small window, or no longer.
    fn small_film(&mut self, site: u64, of: (u64, u64), size: Option<(u32, u32)>) {
        let Some((tab, touched, from)) = self.frames.holder(site, of.0, of.1) else { return };
        let Some(size) = size else {
            // It knows already.
            self.small.take_if(|s| s.of == of);
            self.small_wanted.take_if(|w| w.1 == of);
            return;
        };
        let asked = self.small_asked.take().is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        let is_there = self.small.as_ref().is_some_and(|s| s.of == of);
        if !(touched || asked || is_there) {
            return from.tab(of.0, TabInput::Small(Small::Closed(false)));
        }
        self.end_small(false);
        self.small_wanted = Some((from, of, tab, size));
    }

    /// Closes the small window and tells the page. `pause`: its film stops.
    fn end_small(&mut self, pause: bool) {
        if let Some(s) = self.small.take() {
            s.tell(Small::Closed(pause));
        }
    }

    /// Opens the window that a page may have, and closes that of a page that
    /// is gone.
    fn watch_small(&mut self, event_loop: &ActiveEventLoop) {
        for id in std::mem::take(&mut self.shut) {
            if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                self.close_tab(i, event_loop);
            }
        }
        if let Some((site, of, tab, size)) = self.small_wanted.take() {
            self.small = SmallWindow::open(event_loop, &self.context, site.clone(), of, tab, size);
            if self.small.is_none() {
                site.tab(of.0, TabInput::Small(Small::Closed(false)));
            }
        }
        if self.small.as_ref().is_some_and(|s| self.frames.holder(s.site(), s.of.0, s.of.1).is_none()) {
            self.small = None;
        }
    }

    /// Does what a page wants, perhaps one in a frame.
    fn wanted(&mut self, site: u64, from: (u64, u64), w: Wanted) {
        let by_id = |tabs: &[Tab], id: u64| tabs.iter().position(|t| t.id == id);
        match w {
            Wanted::Event(id, e) if id == from.0 => {
                if let Some(index) = self.tab_of(site, id, from.1) {
                    if let TabEvent::Entry { url, .. } = &e {
                        self.frames.moved(id, url);
                    }
                    self.event(index, e);
                }
            }
            Wanted::Event(id, e) => {
                if let Some(index) = by_id(&self.tabs, id) {
                    // Only what the user has allowed gets here.
                    if !matches!(e, TabEvent::Log { .. }) {
                        self.tabs[index].touched = Some(Instant::now());
                    }
                    self.event(index, e);
                }
            }
            Wanted::Ask(id, frame, e) => {
                let TabEvent::Dialog { id: number, .. } = e else { return };
                match by_id(&self.tabs, id).filter(|i| self.tabs[*i].dialog.is_none()) {
                    Some(index) => {
                        self.event(index, e);
                        if let Some(d) = &mut self.tabs[index].dialog {
                            d.frame = Some(frame);
                        }
                    }
                    None => self.frames.tell_page(frame.0, frame.1, TabInput::Answer { id: number, value: None }),
                }
            }
            Wanted::Redraw(id) => {
                if id == self.tab().id {
                    self.redraw();
                }
            }
            Wanted::Leave(id, to) => {
                if let Some(index) = by_id(&self.tabs, id) {
                    self.tabs[index].touched = Some(Instant::now());
                    let post = to.post.map(Arc::unwrap_or_clone);
                    self.event(
                        index,
                        TabEvent::Navigate { url: to.url, post, replace: false, new_tab: false, saved: Vec::new() },
                    );
                }
            }
            Wanted::Menu(id, slot, under) => {
                if id == self.tab().id {
                    self.menu_from = slot;
                    self.page_menu(under);
                }
            }
            Wanted::Choose { slot, doc, accept, many } => self.choose((slot, doc), accept, many),
            Wanted::Popup { tab, by, doc, inner, number, to, name } => {
                if tab != self.tab().id {
                    return;
                }
                let blank = || Url::parse("about:blank").map(Navigation::from);
                let Some(to) = to.or_else(|| blank().ok()) else { return };
                // Known before its page comes.
                let id = self.next_id + 1;
                self.frames.is_popup(id, by, doc, inner, number, name);
                self.open_tab(to, true);
                debug_assert!(self.tab().id == id);
            }
            Wanted::Shut(id) => {
                let may = self.frames.has_opener(id);
                if by_id(&self.tabs, id).is_some_and(|i| may || self.tabs[i].history.len() <= 1) {
                    self.shut.push(id);
                }
            }
            Wanted::Front(id) => {
                let newest = (id == NEWEST).then(|| self.tabs.len() - 1).filter(|i| self.tabs[*i].loading.is_some());
                // Only the page in front may show another one.
                if from.0 >= frames::FIRST || from.0 == self.tab().id {
                    newest.or_else(|| by_id(&self.tabs, id)).into_iter().for_each(|i| self.activate(i));
                }
            }
            Wanted::Full(id, frame, on) => {
                if on && id == self.tab().id && !self.tab().crashed {
                    if self.full.is_some() {
                        self.set_full(false, true);
                    }
                    self.full_frame = Some(frame);
                    self.set_full(true, true);
                } else if !on && self.full_frame == Some(frame) {
                    self.set_full(false, true);
                } else {
                    self.frames.set_full(frame, false);
                }
            }
        }
    }

    /// The tab that shows this document of this process.
    fn tab_of(&self, site: u64, tab: u64, doc: u64) -> Option<usize> {
        let is_it = |t: &Tab| t.id == tab && t.document == doc && t.site.as_ref().is_some_and(|s| s.id == site);
        self.tabs.iter().position(is_it)
    }

    /// Does what a page asks for, as far as it may.
    fn event(&mut self, index: usize, event: TabEvent) {
        let active = index == self.active;
        let tab = &mut self.tabs[index];
        // Right after a click or key the page may do more than on its own.
        let asked = tab.touched.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        match event {
            TabEvent::Navigate { url, post, replace, new_tab, saved } => {
                if url.as_str().len() > MAX_ADDRESS {
                    return;
                }
                if !asked && !tab.may_wander() {
                    return self.say("Az oldal leállítva", "Megállás nélkül máshová irányítana.");
                }
                if new_tab && !asked {
                    let host = url.host_str().unwrap_or_default().to_string();
                    self.say("Felugró lap letiltva", &host);
                    return;
                }
                // Until it is loaded, a page that leads elsewhere is no place to go back to.
                let replace = replace || !tab.complete && !asked;
                let from = tab.url().filter(|u| u.scheme() != "fastshark").cloned();
                if !self.is_allowed(index, &url) {
                    return;
                }
                let to = Navigation { referrer: from, post: post.map(Arc::new), saved, ..url.into() };
                if new_tab {
                    return self.open_tab(to, false);
                }
                if active && !replace {
                    return self.navigate(to);
                }
                let tab = &mut self.tabs[index];
                if replace {
                    tab.instead(to);
                } else {
                    tab.push(to);
                }
                self.load(index, false);
                if active {
                    self.show_address();
                }
            }
            TabEvent::Refresh(seconds, url) => {
                if seconds.is_finite() && self.is_allowed(index, &url) {
                    let at = Instant::now() + Duration::from_secs_f32(seconds.clamp(0.0, 1e6));
                    self.tabs[index].refresh = Some((at, url));
                }
            }
            TabEvent::Reload if asked || tab.may_wander() => self.load(index, true),
            TabEvent::Saved(s) => tab.save(s),
            TabEvent::Entry { url, state, replace, saved } => {
                // Anything else would show a false address.
                if url.as_str().len() > MAX_ADDRESS || !tab.url().is_some_and(|now| same_origin(now, &url)) {
                    return;
                }
                if !replace {
                    self.note_visit(&url);
                }
                let tab = &mut self.tabs[index];
                let to = Navigation { url, ..tab.history[tab.position].to.clone() };
                tab.same_page(to, state, replace, saved);
                tab.tell(TabInput::HistoryLength(tab.history.len()));
                if active && !self.address.focused {
                    self.show_address();
                }
                self.look_again();
            }
            TabEvent::Go(step) => {
                if active {
                    self.go(step as isize);
                }
            }
            TabEvent::Menu(under) if active && asked => {
                self.menu_from = tab.id;
                self.page_menu(under);
            }
            TabEvent::Choose { accept, many } => {
                let page = (tab.id, tab.document);
                if active && asked {
                    self.choose(page, accept, many);
                } else {
                    tab.tell(TabInput::Chosen(Vec::new()));
                }
            }
            TabEvent::Copy(clip) => {
                if asked && let Some(b) = self.clipboard() {
                    let _ = match (clip.picture, clip.html) {
                        (Some(((w, h), bytes)), _) if bytes.len() == w as usize * h as usize * 4 && w > 0 && h > 0 => b
                            .set_image(arboard::ImageData {
                                width: w as usize,
                                height: h as usize,
                                bytes: bytes.into(),
                            }),
                        (_, Some(html)) => b.set_html(html, clip.text),
                        _ => b.set_text(clip.text.unwrap_or_default()),
                    };
                }
            }
            TabEvent::Unused(n) => {
                let known = self.keys.iter().position(|k| k.0 == n && k.1.elapsed() < Duration::from_secs(5));
                let Some((.., key)) = known.and_then(|i| self.keys.remove(i)).filter(|_| active) else { return };
                self.page_shortcut(&key);
                self.look_again();
            }
            TabEvent::Selected(text) => {
                if let Some(f) = self.find.as_mut().filter(|_| active && !text.is_empty()) {
                    f.field.set(&short(&text, 100));
                    f.field.focus();
                    self.find_changed();
                }
            }
            TabEvent::Message(text) => self.say("Az oldal üzeni", &short(&text, 500)),
            TabEvent::Announce(text, urgent) => {
                // Only what the user has in front of them speaks.
                if active {
                    os::announce(self.handle(), &short(&text, 4000), urgent);
                }
            }
            TabEvent::Dialog { id, kind, text, value } => {
                let mut field = TextField::default();
                field.set(&short(&value, 10_000));
                field.focus();
                tab.dialog =
                    Some(Dialog { id, kind, text: short(&text, 2000), field, login: None, grab: None, frame: None });
                self.look_again();
            }
            TabEvent::Stored { key, old, new } => {
                let Some(url) = tab.url().cloned() else { return };
                for (i, t) in self.tabs.iter().enumerate() {
                    if i != index && t.url().is_some_and(|u| u.origin() == url.origin()) {
                        let (key, old, new) = (key.clone(), old.clone(), new.clone());
                        t.tell(TabInput::Stored { key, old, new, url: url.to_string() });
                    }
                }
            }
            TabEvent::Loaded => tab.complete = true,
            TabEvent::Log { level, text } => {
                let id = tab.id;
                self.tools_logged(id, &level, &text);
            }
            TabEvent::Tools(text) => {
                let id = tab.id;
                self.tell_tools_of(id, || text);
            }
            TabEvent::Awake(on) => tab.awake = on,
            TabEvent::Frozen(f) => self.pack(index, f),
            TabEvent::Fullscreen(true) => {
                if active && asked && !tab.crashed {
                    self.set_full(true, true);
                } else {
                    tab.tell(TabInput::Fullscreen(false));
                }
            }
            TabEvent::Fullscreen(false) => {
                if active && self.full.is_some_and(|f| f.2) {
                    self.set_full(false, true);
                } else {
                    tab.tell(TabInput::Fullscreen(false));
                }
            }
            // The rest is about frames, which has been looked after.
            _ => {}
        }
    }

    /// Shows a tab: with this address, or of this site. Opens one if there is
    /// none.
    fn seek(&mut self, url: Url, exact: bool) {
        let is_it = |t: &Tab, exact: bool| {
            t.url().is_some_and(|u| if exact { *u == url } else { sites::origin(u) == sites::origin(&url) })
        };
        let found = self.tabs.iter().position(|t| is_it(t, true));
        match found.or_else(|| self.tabs.iter().position(|t| !exact && is_it(t, false))) {
            Some(i) => self.activate(i),
            None if exact => self.open_tab(url.into(), true),
            None => {}
        }
        if let Some((w, _)) = &self.window {
            w.set_minimized(false);
            w.focus_window();
        }
        self.look_again();
    }

    /// A page wants to use a microphone, a camera or the screen. Only the one
    /// that the user looks at may ask.
    fn asks_to_grab(&mut self, site: u64, id: u64, page: &Url, wish: capture::Wanted) {
        let t = &self.tabs[self.active];
        let own = t.site.iter().cloned().chain(self.frames.sites_of(t.id)).find(|s| s.id == site);
        let Some(site) = own else {
            // Its process has another tab, which has to wait for its turn.
            let other = self.tabs.iter().filter_map(|t| t.site.as_ref()).find(|s| s.id == site);
            return other.into_iter().for_each(|s| s.refuse(id, Why::Denied));
        };
        let origin = sites::origin(page);
        if wish.note.is_some() {
            // Only for the address that the user sees, and only once.
            let is_seen = t.url().map(sites::origin).as_ref() == Some(&origin) && t.dialog.is_none();
            match crate::notes::choice(&origin) {
                Some(true) => return site.send(ToSite::Grab { id, event: Held::Allowed(None, None) }),
                None if is_seen => {}
                _ => return site.refuse(id, Why::Denied),
            }
        }
        if let Some(key) = wish.key {
            // Only for the address that the user sees: a frame in the page may
            // be from somebody else.
            if t.url().map(sites::origin).as_ref() != Some(&origin) || t.dialog.is_some() {
                return site.refuse(id, Why::Denied);
            }
            return site.use_key(id, page, key, self.handle());
        }
        let is_screen = wish.picture.as_ref().is_some_and(|p| p.screen);
        // For the screen it is a question each time.
        if !is_screen && kinds(&wish).into_iter().all(|k| site.is_allowed(&origin, k)) {
            return if wish.paste { self.give_clip(&site, id) } else { site.grab(id, wish) };
        }
        if t.dialog.is_some() {
            return site.refuse(id, Why::Denied);
        }
        let who = page.host_str().unwrap_or("Ez a fájl");
        let what = match (&wish.sound, &wish.picture) {
            _ if wish.place.is_some() => "tudni szeretné, hol vagy",
            _ if wish.listen.is_some() => {
                "hallani szeretné a mikrofonodon, mit mondasz, hogy szöveggé alakítsa. A felismerést a Windows végzi, a gépeden"
            }
            _ if wish.note.is_some() => {
                "értesítéseket szeretne küldeni neked. Ezek akkor is megjelennek, amikor épp más programot használsz"
            }
            _ if wish.paste => "látni szeretné, mit másoltál ki legutóbb (a vágólapodat)",
            (Some(_), Some(p)) if p.screen => {
                "látni szeretné a képernyődet, egy másik lapodat vagy egy ablakodat. Amíg engeded, mindent lát, ami azon van, és ha egy lapot választasz, a hangját is hallja"
            }
            (_, Some(p)) if p.screen => {
                "látni szeretné a képernyődet, egy másik lapodat vagy egy ablakodat. Amíg engeded, mindent lát, ami azon van"
            }
            (Some(_), Some(_)) => "használni szeretné a mikrofonodat és a kamerádat",
            (None, _) => "használni szeretné a kamerádat",
            (Some(_), None) => "használni szeretné a mikrofonodat",
        };
        let text = format!("{who} {what}.");
        let (mut names, mut windows) = (Vec::new(), Vec::new());
        if is_screen {
            names.push("Teljes képernyő".to_string());
            let tabs = self.tabs.iter().filter(|o| o.id != t.id && o.site.is_some() && o.document != 0);
            let tabs: Vec<_> = tabs.map(|t| (format!("{TAB}{}", t.id), format!("Lap: {}", t.title()))).collect();
            let others: Vec<_> =
                crate::capture::windows().into_iter().map(|(id, t)| (id, format!("Ablak: {t}"))).collect();
            // As many as there is room for in the window.
            let room = (self.viewport().height * self.zoom / 32.0 - 7.0).clamp(4.0, 24.0) as usize;
            let first = room.saturating_sub(others.len()).max(room / 2);
            let first = first.min(tabs.len());
            for (id, title) in tabs.into_iter().take(first).chain(others.into_iter().take(room - first)) {
                names.push(short(&title, 200));
                windows.push(id);
            }
        }
        let grab = Some(Asked { site, id, origin, wish, choices: (names, 0), windows });
        let dialog = Dialog {
            id: 0,
            kind: DialogKind::Confirm,
            text,
            field: TextField::default(),
            login: None,
            grab,
            frame: None,
        };
        self.tabs[self.active].dialog = Some(dialog);
        self.look_again();
    }

    fn answer_dialog(&mut self, accept: bool) {
        let t = &mut self.tabs[self.active];
        if let Some(d) = t.dialog.take_if(|d| d.login.is_some()) {
            if let Some((url, password)) = d.login.filter(|_| accept) {
                self.engine.net.logins.set(&url, &d.field.text, &password.text);
                self.load(self.active, true);
            }
        } else if let Some(mut d) = t.dialog.take_if(|d| d.grab.is_some()) {
            if let Some(a) = d.grab.as_mut().filter(|a| a.wish.note.is_some()) {
                crate::notes::choose(&a.origin, Some(accept));
                if accept {
                    let id = std::mem::take(&mut a.id);
                    a.site.send(ToSite::Grab { id, event: Held::Allowed(None, None) });
                }
            } else if let Some(a) = d.grab.as_mut().filter(|_| accept) {
                match a.tab() {
                    Some(tab) => self.share(tab, a),
                    None if a.wish.paste => {
                        a.site.allow(&a.origin, capture::Kind::Clipboard);
                        self.give_clip(&a.site.clone(), std::mem::take(&mut a.id));
                    }
                    None => a.allow(),
                }
            }
        } else if let Some(d) = t.dialog.take() {
            let answer = TabInput::Answer { id: d.id, value: accept.then_some(d.field.text) };
            match d.frame {
                Some((slot, doc, _)) => self.frames.tell_page(slot, doc, answer),
                None => t.tell(answer),
            }
        } else if let Some(s) = self.stuck() {
            if accept {
                s.kill();
            } else {
                s.be_patient();
            }
        }
        self.look_again();
    }

    /// The process of the page that is shown, if it does not answer.
    fn stuck(&self) -> Option<Arc<Site>> {
        let s = self.tabs[self.active].site.as_ref()?;
        s.silent_since().filter(|t| t.elapsed() >= PATIENCE).map(|_| s.clone())
    }

    /// Cursor and link under the mouse.
    fn look(&self) -> &Look {
        let t = &self.tabs[self.active];
        self.frames.look(t.id).unwrap_or(&t.look)
    }

    /// The one that the mouse is over.
    fn look_at(&self, hit: Hit) -> &Look {
        let tools = self.tools.as_ref().filter(|_| hit == Hit::Tools);
        tools.map_or_else(|| self.look(), |t| &t.look)
    }

    /// The user does something with the page.
    fn page_input(&mut self, i: TabInput) {
        let t = self.tab();
        t.touched = Some(Instant::now());
        let id = t.id;
        self.frames.input(id, i);
        if let Some(s) = &self.tab().site {
            s.ask();
        }
    }

    fn page_mouse(&mut self, kind: MouseKind, button: u8) {
        let ((x, y), modifiers) = (self.page_point(), self.modifiers());
        let input = TabInput::Mouse { n: 0, kind, x, y, button, modifiers };
        if matches!(kind, MouseKind::Down | MouseKind::Up) {
            self.page_input(input);
        } else {
            let id = self.tab().id;
            self.frames.input(id, input);
        }
    }

    /// The tab stays at the page it had.
    fn downloading(&mut self, id: u64, load: u64, file: Arc<Download>, event_loop: &ActiveEventLoop) {
        self.notice = Some(Notice::Download(file));
        self.notice_until = None;
        if let Some(index) = self.waiting_tab(id, load) {
            let tab = &mut self.tabs[index];
            tab.loading = None;
            if !tab.undo_push() {
                if self.tabs.len() > 1 {
                    self.close_tab(index, event_loop);
                } else {
                    let tab = self.tab();
                    tab.history.clear();
                    tab.push(internal::start_url().into());
                    self.load(index, false);
                }
            }
            self.show_address();
        }
        self.look_again();
    }

    /// Shows only the page, or everything again. `page`: it wants so itself.
    fn set_full(&mut self, on: bool, page: bool) {
        let old = self.full.take();
        if let Some((id, document, true)) = old
            && let Some(t) = self.tabs.iter().find(|t| (t.id, t.document) == (id, document))
        {
            match self.full_frame.take_if(|_| !on) {
                Some(f) => self.frames.set_full(f, false),
                None => t.tell(TabInput::Fullscreen(on && page)),
            }
        }
        if on {
            let t = self.tab();
            let new = (t.id, t.document, page);
            if page && old != Some(new) {
                match self.full_frame {
                    Some(f) => self.frames.set_full(f, true),
                    None => self.tab().tell(TabInput::Fullscreen(true)),
                }
            }
            self.full = Some(new);
            self.address.focused = false;
            // Nobody should take a page for the desktop or another program.
            let from = self.tab().url().and_then(|u| u.host_str()).unwrap_or("Az oldal").to_string();
            self.say(&short(&from, 60), "Teljes képernyő. Kilépés: Esc vagy F11");
        } else if matches!(self.notice, Some(Notice::Text(..))) {
            self.notice = None;
        }
        if let Some((w, _)) = &self.window {
            w.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
        }
        self.redraw();
    }

    /// Another page must not inherit the whole screen, and the display may
    /// sleep when no film plays.
    fn watch_full(&mut self) {
        let t = &self.tabs[self.active];
        let is_other = |f: (u64, u64, bool)| f.0 != t.id || f.2 && f.1 != t.document;
        let awake = (t.awake || self.frames.is_awake(t.id)) && !t.crashed;
        if self.full.is_some_and(is_other) {
            self.set_full(false, false);
        }
        let awake = awake || self.small.as_ref().is_some_and(|s| !s.paused);
        if awake != std::mem::replace(&mut self.awake, awake) {
            os::keep_awake(awake);
        }
    }

    fn say(&mut self, title: &str, detail: &str) {
        self.notice = Some(Notice::Text(title.into(), detail.into()));
        self.notice_until = Some(Instant::now() + Duration::from_secs(6));
        self.look_again();
    }

    /// Follows `<meta http-equiv=refresh>`. Returns when the next one is due.
    fn refresh(&mut self) -> Option<Instant> {
        for i in 0..self.tabs.len() {
            let t = &mut self.tabs[i];
            if t.refresh.as_ref().is_none_or(|(at, _)| *at > Instant::now()) || t.loading.is_some() {
                continue;
            }
            let Some((_, url)) = t.refresh.take() else { continue };
            let entry = &mut t.history[t.position];
            entry.scroll = if entry.to.url == url { t.look.scroll } else { 0.0 };
            entry.to = Navigation { referrer: Some(entry.to.url.clone()), ..url.into() };
            entry.answer = None;
            self.load(i, true);
        }
        self.tabs.iter().filter(|t| t.loading.is_none()).filter_map(|t| t.refresh.as_ref().map(|r| r.0)).min()
    }

    /// The number that Windows has for our window.
    fn handle(&self) -> isize {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match self.window.as_ref().and_then(|(w, _)| Some(w.window_handle().ok()?.as_raw())) {
            Some(RawWindowHandle::Win32(w)) => w.hwnd.get(),
            _ => 0,
        }
    }

    /// Lets the user choose files for a page, without waiting for that here.
    fn choose(&mut self, page: (u64, u64), accept: String, many: bool) {
        if std::mem::replace(&mut self.choosing, true) {
            return self.give(page, Vec::new());
        }
        let window = self.handle();
        let proxy = self.proxy.clone();
        let work = move || {
            let files = picker::choose(&accept, many, window);
            let _ = proxy.send_event(Event::Picked { page, files });
        };
        if std::thread::Builder::new().name("files".into()).spawn(work).is_err() {
            self.choosing = false;
        }
    }

    /// Gives dropped files to the page below the mouse.
    fn drop_files(&mut self) {
        let paths = std::mem::take(&mut self.dropped);
        if paths.is_empty() || self.tab().dialog.is_some() || self.tab().site.is_none() {
            return;
        }
        let corner = self.window.as_ref().and_then(|(w, _)| w.inner_position().ok());
        if let (Some((x, y)), Some(c)) = (picker::mouse(), corner) {
            self.mouse = PhysicalPosition::new(f64::from(x - c.x), f64::from(y - c.y));
        }
        let (page, at) = ((self.tab().id, self.tab().document), self.page_point());
        let proxy = self.proxy.clone();
        let work = move || {
            let files = picker::read_all(&paths);
            let _ = proxy.send_event(Event::Dropped { page, at, files });
        };
        let _ = std::thread::Builder::new().name("files".into()).spawn(work);
    }

    fn picked(&mut self, page: (u64, u64), files: Result<Vec<Given>, String>) {
        self.choosing = false;
        let files = files.unwrap_or_else(|e| {
            self.say("Nem adható át", &e);
            Vec::new()
        });
        self.give(page, files);
    }

    fn give(&mut self, (id, doc): (u64, u64), files: Vec<Given>) {
        match self.tabs.iter().find(|t| t.id == id) {
            Some(t) if t.document == doc => t.tell(TabInput::Chosen(files)),
            Some(_) => {}
            None => self.frames.tell_page(id, doc, TabInput::Chosen(files)),
        }
    }

    // ---- Page view ----

    /// Whether nobody else can read what goes to the site that is shown.
    fn sealed(&self) -> Option<bool> {
        let t = &self.tabs[self.active];
        let u = t.url().filter(|_| !t.written)?;
        match u.scheme() {
            "https" => Some(true),
            "http" if !matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) => Some(false),
            _ => None,
        }
    }

    /// Tells who the site is, as far as that is known.
    fn show_seal(&mut self) {
        let (Some(good), Some(url)) = (self.sealed(), self.tab().url().cloned()) else { return };
        if self.tab().dialog.is_some() {
            return;
        }
        let kept = self.engine.net.certificate(&url);
        let text = seal_text(&url, good, kept.as_ref());
        let field = TextField::default();
        self.tab().dialog =
            Some(Dialog { id: 0, kind: DialogKind::Alert, text, field, login: None, grab: None, frame: None });
        self.look_again();
    }

    fn overlays(&self) -> Overlays {
        let t = &self.tabs[self.active];
        let dialog = match &t.dialog {
            Some(d) => Some(d.kind != DialogKind::Alert),
            None => self.stuck().map(|_| true),
        };
        Overlays {
            find: self.find.is_some(),
            notice: self.notice.is_some(),
            suggested: if self.address.focused { self.suggested.1.len() } else { 0 },
            seal: self.sealed().is_some(),
            dialog,
            choices: t.dialog.as_ref().and_then(|d| d.grab.as_ref()).map_or(0, |g| g.choices.0.len()),
            trouble: t.crashed,
            frozen: t.frozen.is_some(),
        }
    }

    fn scroll_state(&self) -> (f32, f32, f32) {
        let t = &self.tabs[self.active];
        (t.look.scroll, if t.crashed { 0.0 } else { t.look.height }, self.viewport().height)
    }

    // ---- Selecting and searching ----

    /// Mouse position in CSS pixels, relative to the page area.
    fn page_point(&self) -> (f32, f32) {
        let k = self.page_scale();
        let top = self.chrome().map_or(0, |c| c.page_area().y0);
        (self.mouse.x as f32 / k, (self.mouse.y as f32 - top as f32) / k)
    }

    fn release(&mut self) {
        (self.dragging, self.marking, self.held) = (false, None, None);
        if std::mem::take(&mut self.pressed) {
            self.page_mouse(MouseKind::Up, 0);
        }
        if let Some(t) = &mut self.tools {
            t.dragging = false;
            if std::mem::take(&mut t.pressed) {
                self.tools_mouse(MouseKind::Up, 0);
            }
        }
    }

    fn find_step(&mut self, step: i32) {
        let (id, own) = (self.tab().id, self.tab().look.found);
        let (at, count) = self.frames.found(id, own);
        if count > 0 {
            let to = at.map_or(0, |i| (i as i64 + i64::from(step)).rem_euclid(count as i64) as usize);
            self.frames.find_go(id, own.1.min(1 << 24), to);
        }
    }

    fn find_changed(&mut self) {
        if let Some(f) = &self.find {
            let query = f.field.text.clone();
            let id = self.tab().id;
            self.frames.find(id, Some(query));
        }
        self.look_again();
    }

    fn open_find(&mut self) {
        self.address.focused = false;
        self.find.get_or_insert_default().field.focus();
        // What is selected becomes the text to look for.
        self.tab().tell(TabInput::Selected);
        self.find_changed();
    }

    /// Leaves the current match selected.
    fn close_find(&mut self) {
        self.find = None;
        let id = self.tab().id;
        self.frames.find(id, None);
        self.look_again();
    }

    fn toggle_bookmark(&mut self) {
        let t = self.tab();
        let Some(url) = t.url().filter(|u| u.scheme() != "fastshark").cloned() else { return };
        let title = t.title();
        let add = !self.profile.is_bookmarked(&url);
        match self.profile.set_bookmark(&url, add.then_some(&title)) {
            Ok(()) => self.look_again(),
            Err(why) => self.say("Könyvjelző", &why),
        }
    }

    fn update_hover(&mut self) {
        let Some(chrome) = self.chrome() else { return };
        let (x, y) = (self.mouse.x as i32, self.mouse.y as i32);
        let hit = if let Some(m) = &self.menu {
            Hit::Menu(m.line_at((chrome.width, chrome.height), chrome.scale, x, y))
        } else if x < 0 || y < 0 {
            Hit::Nothing
        } else {
            chrome.hit(x, y, self.tabs.len(), self.scroll_state(), self.overlays())
        };
        let shape = match hit {
            Hit::Address | Hit::FindField => CursorIcon::Text,
            Hit::ToolsEdge => CursorIcon::RowResize,
            Hit::Page | Hit::Tools => match self.look_at(hit).cursor {
                // Nothing at all would confuse more than it helps.
                Cursor::Arrow | Cursor::None => CursorIcon::Default,
                Cursor::Hand => CursorIcon::Pointer,
                Cursor::Text => CursorIcon::Text,
                Cursor::VerticalText => CursorIcon::VerticalText,
                Cursor::ContextMenu => CursorIcon::ContextMenu,
                Cursor::Help => CursorIcon::Help,
                Cursor::Progress => CursorIcon::Progress,
                Cursor::Wait => CursorIcon::Wait,
                Cursor::Cell => CursorIcon::Cell,
                Cursor::Crosshair => CursorIcon::Crosshair,
                Cursor::Alias => CursorIcon::Alias,
                Cursor::Copy => CursorIcon::Copy,
                Cursor::Move => CursorIcon::Move,
                Cursor::NoDrop => CursorIcon::NoDrop,
                Cursor::NotAllowed => CursorIcon::NotAllowed,
                Cursor::Grab => CursorIcon::Grab,
                Cursor::Grabbing => CursorIcon::Grabbing,
                Cursor::AllScroll => CursorIcon::AllScroll,
                Cursor::ColResize => CursorIcon::ColResize,
                Cursor::RowResize => CursorIcon::RowResize,
                Cursor::NResize => CursorIcon::NResize,
                Cursor::EResize => CursorIcon::EResize,
                Cursor::SResize => CursorIcon::SResize,
                Cursor::WResize => CursorIcon::WResize,
                Cursor::NeResize => CursorIcon::NeResize,
                Cursor::NwResize => CursorIcon::NwResize,
                Cursor::SeResize => CursorIcon::SeResize,
                Cursor::SwResize => CursorIcon::SwResize,
                Cursor::EwResize => CursorIcon::EwResize,
                Cursor::NsResize => CursorIcon::NsResize,
                Cursor::NeswResize => CursorIcon::NeswResize,
                Cursor::NwseResize => CursorIcon::NwseResize,
                Cursor::ZoomIn => CursorIcon::ZoomIn,
                Cursor::ZoomOut => CursorIcon::ZoomOut,
            },
            Hit::Thaw | Hit::Frozen => CursorIcon::Pointer,
            _ => CursorIcon::Default,
        };
        if shape != self.cursor {
            self.cursor = shape;
            if let Some((w, _)) = &self.window {
                w.set_cursor(shape);
            }
        }
        let on = match hit {
            Hit::Tab(i) | Hit::CloseTab(i) => self.tabs.get(i).map(|t| t.id),
            _ => None,
        };
        if on != self.resting.map(|r| r.0) {
            (self.resting, self.tip) = (on.map(|id| (id, Instant::now())), None);
        }
        if hit != self.hover {
            self.hover = hit;
            self.look_again();
        }
    }

    /// Pages may ask for the size of the screen, which can be another one now.
    fn measure_screen(&self) {
        let screen = self.window.as_ref().and_then(|(w, _)| w.current_monitor()).map(|m| m.size());
        let k = self.page_scale();
        self.sites.set_screen(screen.map(|s| (s.width as f32 / k, s.height as f32 / k)));
    }

    /// Gives the process of the visible page something to draw on.
    fn fit(&mut self, chrome: &Chrome) {
        let a = chrome.page_area();
        let (w, h) = ((a.x1 - a.x0).max(1) as u32, (a.y1 - a.y0).max(1) as u32);
        self.sit(w, h);
        let t = &self.tabs[self.active];
        self.screen.give_to(t.id, t.site.as_ref(), w, h);
        let (viewport, scale) = (self.viewport(), self.page_scale());
        let id = self.tab().id;
        if self.told != Some((id, viewport, scale)) {
            self.told = Some((id, viewport, scale));
            self.measure_screen();
            self.tab().tell_both(TabInput::Viewport(viewport, scale));
        }
        self.frames.set_scale(id, scale);
    }

    // ---- Tabs that others see ----

    fn is_shared(&self, tab: u64) -> bool {
        self.shares.iter().any(|s| s.tab == tab)
    }

    /// Shows a tab to a page, which the user has allowed.
    fn share(&mut self, tab: u64, a: &mut Asked) {
        let index = self.tabs.iter().position(|t| t.id == tab && t.site.is_some());
        let Some(index) = index else { return };
        let Some(share) = Share::new(&a.site, a.id, tab, &a.wish) else { return };
        a.id = 0;
        let is_first = !self.is_shared(tab);
        self.shares.push(share);
        if is_first && index != self.active {
            let (viewport, scale) = (self.viewport(), self.page_scale());
            self.tabs[index].tell_both(TabInput::Viewport(viewport, scale));
            self.tabs[index].tell_both(TabInput::Visible(true));
            self.frames.set_scale(tab, scale);
            self.frames.set_visible(tab, true);
        }
    }

    /// Nobody shall see this tab any more.
    fn unshare(&mut self, tab: u64) {
        self.shares.iter().filter(|s| s.tab == tab).for_each(Share::stop);
    }

    /// Each tab that is seen somewhere has something of its own to draw on.
    fn sit(&mut self, w: u32, h: u32) {
        let id = self.tabs[self.active].id;
        if self.screen.tab != id {
            let next = self.seats.remove(&id).unwrap_or_default();
            let old = std::mem::replace(&mut self.screen, next);
            self.seats.insert(old.tab, old);
        }
        for t in &self.tabs {
            if t.id != id && self.shares.iter().any(|s| s.tab == t.id) {
                self.seats.entry(t.id).or_default().give_to(t.id, t.site.as_ref(), w, h);
            }
        }
        let shares = &self.shares;
        self.seats.retain(|id, s| {
            let is_used = shares.iter().any(|s| s.tab == *id);
            if !is_used {
                s.give_to(0, None, w, h);
            }
            is_used
        });
    }

    /// Tells the processes of tabs that others hear, and those that were heard.
    fn pass_sound(&mut self) {
        let mut wanted: HashMap<u64, HashMap<u64, Vec<_>>> = HashMap::new();
        let mut sites = std::mem::take(&mut self.heard);
        for s in self.shares.iter().filter(|s| s.sound.strong_count() > 0) {
            for (slot, site) in self.frames.slots_of(s.tab) {
                wanted.entry(site.id).or_default().entry(slot).or_default().push(s.sound.clone());
                if !sites.iter().any(|o| o.id == site.id) {
                    sites.push(site);
                }
            }
        }
        for s in sites {
            let to = wanted.remove(&s.id);
            s.listen(to.clone().unwrap_or_default());
            if to.is_some() {
                self.heard.push(s);
            }
        }
    }

    fn watch_shares(&mut self) -> Option<Instant> {
        self.pass_sound();
        if self.shares.is_empty() {
            return None;
        }
        let over: Vec<Share> = self.shares.extract_if(.., |s| s.is_over()).collect();
        for tab in over.iter().map(|s| s.tab) {
            let rest = Instant::now() + self.freeze_after();
            let is_seen = self.is_shared(tab) || self.tabs[self.active].id == tab;
            if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab && !is_seen) {
                t.rest_at = Some(rest);
                t.tell_both(TabInput::Visible(false));
                self.frames.set_visible(tab, false);
            }
            self.look_again();
        }
        let chrome = self.chrome()?;
        let a = chrome.page_area();
        self.sit((a.x1 - a.x0).max(1) as u32, (a.y1 - a.y0).max(1) as u32);
        let mouse = (self.mouse.x as i32 - a.x0, self.mouse.y as i32 - a.y0);
        let pointed = (self.hover == Hit::Page).then_some(self.tabs[self.active].id);
        let (tabs, frames, screen, seats) = (&self.tabs, &self.frames, &self.screen, &self.seats);
        let draw = |tab: u64, to: &mut Vec<u32>| {
            let t = tabs.iter().find(|t| t.id == tab)?;
            let from = if screen.tab == tab { screen } else { seats.get(&tab)? };
            let (p, half) = from.of(tab, t.document)?;
            let (w, h) = (p.width as usize, p.height as usize);
            let all = Rect::new(0, 0, w as i32, h as i32);
            to.resize(w * h, 0);
            p.copy(half, to, w, all);
            if frames.has_places(tab) {
                frames.compose(tab, to, w as i32, (0, 0), all, true);
            }
            if pointed == Some(tab) {
                share::mark_mouse(to, (w, h), mouse, chrome.scale);
            }
            Some((w, h))
        };
        self.shares
            .iter_mut()
            .filter_map(|s| {
                let tab = s.tab;
                s.work(|to| draw(tab, to))
            })
            .min()
    }

    fn draw(&mut self) -> Result<(), String> {
        let Some(chrome) = self.chrome() else { return Ok(()) };
        let (Some(w), Some(h)) = (NonZeroU32::new(chrome.width as u32), NonZeroU32::new(chrome.height as u32)) else {
            return Ok(()); // minimized
        };
        self.fit(&chrome);
        self.fit_tools();
        let scroll = self.scroll_state();
        let t = &self.tabs[self.active];
        let shown = self.screen.of(t.id, t.document).is_some();
        if let Some(k) = &t.frozen
            && self.still.as_ref().is_none_or(|s| s.tab != t.id)
        {
            self.still = Still::new(t.id, k);
        } else if shown || t.frozen.is_none() && self.since.elapsed() > 6 * GRACE {
            self.still = None;
        }
        if !shown && self.still.is_none() && t.site.is_some() && self.since.elapsed() < GRACE {
            return Ok(()); // rather a moment later than a white flash
        }
        let notice = self.notice.as_ref().map(|n| match n {
            Notice::Text(title, detail) => (title.clone(), detail.clone(), None),
            Notice::Download(d) => {
                let done = d.done.load(Ordering::Relaxed) as f32;
                let part = d.total.filter(|_| d.result().is_none()).map(|t| done / t.max(1) as f32);
                (d.name(), internal::progress(d), part)
            }
        });
        let title = |t: &Tab| {
            // Whoever listens or looks has to be seen at any time.
            let watched = t.site.as_ref().is_some_and(|s| s.is_watching())
                || self.frames.sites_of(t.id).iter().any(|s| s.is_watching());
            let mark = if watched { "● " } else { "" };
            // So does whatever is seen elsewhere.
            let seen = if self.is_shared(t.id) { "Megosztva: " } else { "" };
            format!("{mark}{seen}{}", t.title())
        };
        let titles: Vec<_> = self.tabs.iter().map(|t| (title(t), t.loading.is_some())).collect();
        let tab = &self.tabs[self.active];
        let why: Vec<char> = tab.why.chars().collect();
        let why: [String; 3] = std::array::from_fn(|i| why.iter().skip(i * 62).take(62).collect());
        let tip = self.tip.as_ref().and_then(|(id, text, _)| {
            let i = self.tabs.iter().position(|t| t.id == *id)?;
            Some((i, titles[i].0.as_str(), text.as_str()))
        });
        let state = chrome::State {
            tabs: &titles,
            active: self.active,
            address: &self.address,
            can_back: tab.can_go(-1),
            can_forward: tab.can_go(1),
            loading: tab.loading.is_some(),
            hover: self.hover,
            scroll,
            across: if tab.crashed { (0.0, 0.0) } else { tab.look.across },
            link: self.frames.look(tab.id).unwrap_or(&tab.look).link.as_deref().filter(|_| self.hover == Hit::Page),
            bookmarked: tab.url().is_some_and(|u| self.profile.is_bookmarked(u)),
            sealed: self.sealed(),
            find: self.find.as_ref().map(|f| {
                let (current, count) = self.frames.found(tab.id, tab.look.found);
                let current = current.unwrap_or(0);
                chrome::Find { field: &f.field, current: current.min(count.saturating_sub(1)), count }
            }),
            notice: notice.as_ref().map(|(title, detail, progress)| chrome::Notice {
                title,
                detail,
                progress: *progress,
            }),
            dialog: None,
            trouble: tab.crashed.then_some(chrome::Trouble {
                title: "Ez az oldal összeomlott",
                text: &["Csak ennek a webhelynek a lapjai álltak le,", "a többi lapod zavartalanul fut tovább."],
                why: &why,
            }),
            frozen: tab.frozen.is_some(),
            tip,
            menu: self.menu.as_ref(),
            suggested: if self.address.focused { (&self.suggested.1, self.suggested.2) } else { (&[], None) },
        };
        let from = tab.url().and_then(|u| u.host_str()).unwrap_or_default();
        let asker = tab.dialog.as_ref().and_then(|d| d.frame.as_ref()).map_or(from, |f| &f.2);
        let question = match tab.dialog.as_ref().and_then(|d| d.grab.as_ref()) {
            Some(_) => "A Fastshark kérdezi".to_string(),
            // Those of pages have a number.
            _ if tab.dialog.as_ref().is_some_and(|d| d.id == 0 && d.kind == DialogKind::Alert) => {
                "A kapcsolat adatai".to_string()
            }
            None => format!("{} üzenete", if asker.is_empty() { "Az oldal" } else { asker }),
        };
        let stuck = self.stuck().map(|_| chrome::Dialog {
            title: from,
            text: "Az oldal nem válaszol. Leállíthatod, vagy várhatsz még rá. A többi lapodat nem érinti.",
            field: None,
            password: None,
            buttons: ("Leállítás", Some("Várok")),
            choices: (&[], 0),
        });
        let asked = tab.dialog.as_ref().map(|d| chrome::Dialog {
            title: &question,
            text: &d.text,
            field: (d.kind == DialogKind::Prompt).then_some(&d.field),
            password: d.login.as_ref().map(|l| &l.1),
            buttons: match d.grab {
                Some(_) => ("Engedem", Some("Tiltom")),
                None => ("OK", (d.kind != DialogKind::Alert).then_some("Mégse")),
            },
            choices: d.grab.as_ref().map_or((&[], 0), |g| (&g.choices.0, g.choices.1)),
        });
        let state = chrome::State { dialog: asked.or(stuck), ..state };
        let changed = std::mem::take(&mut self.changed);
        let tools_new = self.tools.as_mut().is_some_and(|t| std::mem::take(&mut t.is_new));
        let tools = self.tools.as_ref().filter(|_| chrome.below > 0);
        // The system also asks when a part of the window has been covered.
        let whole = self.whole.replace(false) | !self.asked.replace(false);
        let Some((window, surface)) = &mut self.window else { return Ok(()) };
        let dark = self.profile.prefs().dark.unwrap_or(window.theme() == Some(Theme::Dark));
        self.sites.set_dark(dark);
        let theme = if dark { chrome::DARK } else { chrome::LIGHT };
        let looks = chrome.looks(&state, dark, (tab.id, tab.document));
        let before = std::mem::replace(&mut self.looks, looks);
        surface.resize(w, h).map_err(|e| e.to_string())?;
        let mut buffer = surface.buffer_mut().map_err(|e| e.to_string())?;
        let age = buffer.age();
        let mut canvas = Canvas::new(&mut buffer, w.get(), h.get());
        let all = Rect::new(0, 0, chrome.width, chrome.height);
        let area = chrome.page_area();
        let picture = self.screen.of(tab.id, tab.document).filter(|_| !tab.crashed);
        let mut parts = Vec::new();
        if whole
            || age != 1
            || before.above != looks.above
            || (before.size, before.page) != (looks.size, looks.page)
            || picture.is_none()
        {
            parts.push(all);
        } else {
            if before.bars != looks.bars {
                parts.push(Rect { y1: area.y0, ..all });
            }
            if before.thumb != looks.thumb {
                parts.push(Rect { x0: area.x1 - chrome.bar_width(scroll).max(before.width), ..area });
                parts.push(Rect { y0: area.y1 - chrome.bar_width((0.0, 2.0, 0.0)), ..area });
            }
            parts.extend(changed.iter().map(|p| p.moved(area.x0, area.y0).intersect(area)));
            if tools_new {
                parts.push(chrome.tools_area());
            }
            parts.retain(|p| !p.is_empty());
        }
        if parts.is_empty() {
            return Ok(());
        }
        for part in &parts {
            canvas.clip = *part;
            let covered = part.intersect(area);
            if let Some((p, half)) = picture {
                if (p.width as i32, p.height as i32) != (area.x1 - area.x0, area.y1 - area.y0) {
                    canvas.fill(covered, Color::WHITE);
                }
                p.copy_part(half, canvas.pixels, chrome.width as usize, area, covered);
                if self.frames.has_places(tab.id) {
                    self.frames.compose(tab.id, canvas.pixels, chrome.width, (area.x0, area.y0), covered, true);
                }
            } else {
                canvas.fill(covered, Color::WHITE);
                if let Some(s) = self.still.as_ref().filter(|_| !tab.crashed) {
                    s.draw(canvas.pixels, w.get() as usize, area);
                }
            }
            if let Some(t) = tools {
                t.draw(&mut canvas, chrome.tools_area(), *part, chrome.width as usize, theme.line);
            }
            // Most often only the page itself has changed.
            let edge = Rect { x1: area.x1 - chrome.bar_width(scroll), ..area };
            if looks.above != 0 || part.intersect(edge) != *part {
                chrome.paint(&mut canvas, &self.engine.fonts, &theme, &state);
            }
        }
        window.pre_present_notify();
        if parts[0] == all {
            return buffer.present().map_err(|e| e.to_string());
        }
        let size = |a: i32, b: i32| NonZeroU32::new((b - a).max(0) as u32);
        let damage = parts.iter().filter_map(|p| {
            let (width, height) = (size(p.x0, p.x1)?, size(p.y0, p.y1)?);
            Some(softbuffer::Rect { x: p.x0 as u32, y: p.y0 as u32, width, height })
        });
        buffer.present_with_damage(&damage.collect::<Vec<_>>()).map_err(|e| e.to_string())
    }

    // ---- Input ----

    /// Web pages must not open local files or built-in pages, and local files
    /// no built-in ones.
    fn is_allowed(&self, index: usize, url: &Url) -> bool {
        let from = self.tabs[index].url().map(Url::scheme).unwrap_or_default();
        match url.scheme() {
            "http" | "https" => true,
            "file" => matches!(from, "file" | "fastshark"),
            "fastshark" => from == "fastshark",
            _ => false,
        }
    }

    fn press(&mut self, button: MouseButton, event_loop: &ActiveEventLoop) {
        self.update_hover();
        // The user is looking for something else now.
        (self.resting, self.tip) = (self.resting.map(|r| (r.0, Instant::now())), None);
        if let Some(m) = &self.menu {
            let Hit::Menu(Some(i)) = self.hover else { return self.close_menu() };
            let act = m.lines[i].as_ref().map(|l| l.1.clone());
            return self.choose_line(act, event_loop);
        }
        match (button, self.hover) {
            (MouseButton::Right, Hit::Tab(i) | Hit::CloseTab(i)) => {
                let (id, others, closed) = (self.tabs[i].id, self.tabs.len() > 1, !self.closed.is_empty());
                self.show_menu(menu::for_tab(id, others, closed, self.profile.has_before(), self.is_shared(id)));
            }
            (MouseButton::Right, Hit::Address | Hit::FindField) => {
                self.press_field();
                let selected = self.bar().is_some_and(|f| !f.selection().is_empty());
                self.show_menu(menu::for_field(selected, true));
            }
            (MouseButton::Back, _) => self.go(-1),
            (MouseButton::Forward, _) => self.go(1),
            (MouseButton::Middle, Hit::Tab(i) | Hit::CloseTab(i)) | (MouseButton::Left, Hit::CloseTab(i)) => {
                self.close_tab(i, event_loop);
            }
            (MouseButton::Left, Hit::ToolsEdge) => {
                if let Some(t) = &mut self.tools {
                    t.dragging = true;
                }
            }
            (MouseButton::Left | MouseButton::Right, Hit::Tools) => {
                self.address.focused = false;
                if let Some(f) = &mut self.find {
                    f.field.focused = false;
                }
                if let Some(t) = &mut self.tools {
                    (t.focused, t.pressed) = (true, button == MouseButton::Left);
                }
                self.tools_mouse(MouseKind::Down, if button == MouseButton::Left { 0 } else { 2 });
            }
            (MouseButton::Middle, Hit::Page) => self.page_mouse(MouseKind::Down, 1),
            (MouseButton::Right, Hit::Page) => self.page_mouse(MouseKind::Down, 2),
            (MouseButton::Left, Hit::Thaw | Hit::Frozen) => self.thaw(),
            (MouseButton::Left, Hit::Again) => self.load(self.active, false),
            (MouseButton::Left, Hit::Dialog) => {
                let right = self.chrome().is_some_and(|c| self.mouse.x > f64::from(c.width) / 2.0);
                if let Some(d) = &mut self.tab().dialog {
                    d.focus_password(right);
                }
            }
            (MouseButton::Left, Hit::Choice(i)) => {
                if let Some(g) = self.tab().dialog.as_mut().and_then(|d| d.grab.as_mut()) {
                    g.choices.1 = i;
                }
                self.look_again();
            }
            (MouseButton::Left, Hit::Accept) => self.answer_dialog(true),
            (MouseButton::Left, Hit::Cancel) => self.answer_dialog(false),
            (MouseButton::Left, Hit::Page) => {
                self.address.focused = false;
                if let Some(f) = &mut self.find {
                    f.field.focused = false;
                }
                if let Some(t) = &mut self.tools {
                    t.focused = false;
                }
                self.pressed = true;
                self.page_mouse(MouseKind::Down, 0);
            }
            (MouseButton::Left, Hit::FindField) => {
                self.address.focused = false;
                if let Some(f) = &mut self.find {
                    f.field.focus();
                }
            }
            (MouseButton::Left, Hit::FindPrevious) => self.find_step(-1),
            (MouseButton::Left, Hit::FindNext) => self.find_step(1),
            (MouseButton::Left, Hit::FindClose) => self.close_find(),
            (MouseButton::Left, Hit::Bookmark) => self.toggle_bookmark(),
            (MouseButton::Left, Hit::Seal) => self.show_seal(),
            (MouseButton::Left, Hit::CloseNotice) => self.notice = None,
            (MouseButton::Left, Hit::Notice) => {
                if let Some(Notice::Download(_)) = self.notice.take() {
                    self.open_tab(internal::downloads_url().into(), true);
                }
            }
            (MouseButton::Left, Hit::Tab(i)) => {
                self.held = Some((self.tabs[i].id, self.mouse.x));
                self.activate(i);
            }
            (MouseButton::Left, Hit::NewTab) => self.open_tab(internal::start_url().into(), true),
            (MouseButton::Left, Hit::Suggestion(i)) => self.take_suggestion(i),
            (MouseButton::Left, Hit::Back) => self.go(-1),
            (MouseButton::Left, Hit::Forward) => self.go(1),
            (MouseButton::Left, Hit::Reload) => self.reload_or_stop(),
            (MouseButton::Left, Hit::Address) => {
                if self.address.focused {
                    let (at, shift) = (self.address_place(), self.modifiers.shift_key());
                    self.address.go(at, shift);
                } else {
                    self.address.focus();
                }
                self.marking = Some(self.address_place());
            }
            (MouseButton::Left, Hit::ScrollBar) => self.dragging = true,
            _ => {}
        }
        self.look_again();
    }

    /// Brings a frozen page back.
    fn thaw(&mut self) {
        let t = self.tab();
        if t.frozen.is_some() && t.loading.is_none() {
            self.revisit();
        }
    }

    fn reload_or_stop(&mut self) {
        let t = self.tab();
        if t.loading.take().is_some() {
            if let Some((s, _)) = t.opening.take() {
                s.send(ToSite::Cancel { tab: t.id });
            }
            return self.look_again();
        }
        t.history[t.position].scroll = t.look.scroll;
        if t.history[t.position].answer.is_some() {
            let id = t.id;
            if self.resend.take() != Some(id) {
                self.resend = Some(id);
                self.say("Újraküldöd az űrlapot?", "Ha igen, nyomd meg még egyszer a frissítést.");
                return;
            }
        }
        self.load(self.active, true);
    }

    /// Ctrl, or Command on macOS.
    fn command(&self) -> bool {
        if cfg!(target_os = "macos") { self.modifiers.super_key() } else { self.modifiers.control_key() }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(0.3, 5.0);
        self.look_again();
    }

    /// The place in the address under the mouse.
    fn address_place(&self) -> usize {
        let Some(chrome) = self.chrome() else { return self.address.text.len() };
        chrome.address_at(&self.engine.fonts, &self.address, self.sealed().is_some(), self.mouse.x as i32)
    }

    /// Puts a tab where the mouse is.
    fn drag_tab(&mut self, id: u64) {
        let (Some(from), Some(chrome)) = (self.tabs.iter().position(|t| t.id == id), self.chrome()) else { return };
        let to = chrome.place_of_tab(self.mouse.x as i32, self.tabs.len());
        if to != from {
            let active = self.tab().id;
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
            self.active = self.tabs.iter().position(|t| t.id == active).unwrap_or(0);
            self.look_again();
        }
    }

    fn show_menu(&mut self, lines: Vec<menu::Line>) {
        let at = (self.mouse.x as i32 + 1, self.mouse.y as i32 + 1);
        let tab = self.tab().id;
        self.menu = Some(Menu { at, lines, tab });
        self.update_hover();
        self.look_again();
    }

    fn close_menu(&mut self) {
        self.menu = None;
        self.update_hover();
        self.look_again();
    }

    fn page_menu(&mut self, under: Under) {
        if self.tab().dialog.is_some() {
            return;
        }
        let t = self.tab();
        let lines = menu::for_page(under, t.can_go(-1), t.can_go(1), true);
        self.show_menu(lines);
    }

    /// Puts the focus where the right button was used, but keeps what is
    /// selected there.
    fn press_field(&mut self) {
        let is_address = self.hover == Hit::Address;
        if is_address && !self.address.focused {
            self.address.focus();
        } else if !is_address {
            self.address.focused = false;
            if let Some(f) = self.find.as_mut().filter(|f| !f.field.focused) {
                f.field.focus();
            }
        }
    }

    fn choose_line(&mut self, act: Option<Act>, event_loop: &ActiveEventLoop) {
        let Some(menu) = self.menu.take() else { return };
        self.look_again();
        let index = |id: u64, tabs: &[Tab]| tabs.iter().position(|t| t.id == id);
        if menu.tab != self.tab().id {
            return;
        }
        let page = self.tab().url().filter(|u| u.scheme() != "fastshark").cloned();
        match act {
            Some(Act::Open(url)) => self.open_tab(Navigation { referrer: page, ..url.into() }, false),
            Some(Act::Save(url)) => self.save(url, page),
            Some(Act::Text(text)) => {
                if let Some(b) = self.clipboard() {
                    let _ = b.set_text(text);
                }
            }
            Some(Act::Copy { cut }) => self.copy(cut),
            Some(Act::Paste) => self.paste(),
            Some(Act::All) => self.select_all(),
            Some(Act::Go(by)) => self.go(by),
            Some(Act::Reload) => self.reload_or_stop(),
            Some(Act::Small) => {
                self.small_asked = Some(Instant::now());
                self.frames.tell(self.menu_from, TabInput::Small(Small::Start));
            }
            Some(Act::Bookmark) => self.toggle_bookmark(),
            Some(Act::Inspect) => self.open_tools("clicked"),
            Some(Act::CloseTab(id)) => {
                if let Some(i) = index(id, &self.tabs) {
                    self.close_tab(i, event_loop);
                }
            }
            Some(Act::CloseOthers(id)) => {
                while let Some(i) = self.tabs.iter().position(|t| t.id != id) {
                    self.close_tab(i, event_loop);
                }
            }
            Some(Act::Double(id)) => {
                if let Some(url) = index(id, &self.tabs).and_then(|i| self.tabs[i].url().cloned()) {
                    self.open_tab(url.into(), true);
                }
            }
            Some(Act::Reopen) => {
                if let Some(u) = self.closed.pop() {
                    self.open_tab(u.into(), true);
                }
            }
            Some(Act::Restore) => self.restore(),
            Some(Act::Unshare(id)) => self.unshare(id),
            None => {}
        }
        self.update_hover();
    }

    /// Saves a picture, or what a link leads to.
    fn save(&mut self, url: Url, page: Option<Url>) {
        let (engine, proxy) = (self.engine.clone(), self.proxy.clone());
        let work = move || {
            let _ = proxy.send_event(Event::Saving(engine.net.save(&url, page.as_ref())));
        };
        let _ = std::thread::Builder::new().name("save".into()).spawn(work);
    }

    fn copy(&mut self, cut: bool) {
        // Passwords stay in their field.
        if self.tab().dialog.as_ref().and_then(|d| d.login.as_ref()).is_some_and(|l| l.1.focused) {
            return;
        }
        let Some(f) = self.own_field() else { return self.typed(TabInput::Copy { cut }) };
        if f.selection().is_empty() {
            return;
        }
        let text = f.selected().to_string();
        if cut {
            f.delete(true, false);
            self.find_edited();
        }
        if let Some(b) = self.clipboard() {
            let _ = b.set_text(text);
        }
    }

    fn paste(&mut self) {
        let text = self.clipboard().and_then(|c| c.get_text().ok());
        if let Some(f) = self.own_field() {
            f.insert(text.as_deref().unwrap_or_default());
            return self.find_edited();
        }
        let clip = self.clip(text);
        self.typed(TabInput::Paste(clip));
    }

    /// All that was copied last, beside this text.
    fn clip(&mut self, text: Option<String>) -> Clip {
        let html = self.clipboard().and_then(|c| c.get().html().ok());
        // Programs also give a picture of a table, for example.
        let picture = self.clipboard().filter(|_| text.is_none()).and_then(|c| c.get_image().ok());
        let picture = picture.map(|p| ((p.width as u32, p.height as u32), p.bytes.into_owned()));
        let picture = picture.filter(|p| p.1.len() < sites::MAX_MESSAGE as usize - (16 << 20));
        Clip { text, html, picture }
    }

    /// Answers a page that may know what was copied, but only as long as the
    /// user is there.
    fn give_clip(&mut self, site: &Arc<Site>, id: u64) {
        if !self.has_keyboard {
            return site.refuse(id, Why::Denied);
        }
        let text = self.clipboard().and_then(|c| c.get_text().ok());
        let clip = Box::new(self.clip(text));
        site.send(ToSite::Grab { id, event: Held::Clip(clip) });
    }

    fn select_all(&mut self) {
        match self.own_field() {
            Some(f) => f.focus(),
            None => self.typed(TabInput::SelectAll),
        }
    }

    /// The text field that is used now, if it is not one of the page.
    fn own_field(&mut self) -> Option<&mut TextField> {
        let asks = !self.address.focused && self.tab().dialog.as_ref().is_some_and(|d| d.kind == DialogKind::Prompt);
        if asks { self.tab().dialog.as_mut().map(Dialog::focused) } else { self.bar() }
    }

    /// The menu takes all keys while it is open.
    fn menu_key(&mut self, k: &Key, event_loop: &ActiveEventLoop) {
        let Some(m) = &self.menu else { return };
        let now = if let Hit::Menu(i) = self.hover { i } else { None };
        match k {
            Key::Named(NamedKey::ArrowDown) => self.hover = Hit::Menu(m.step(now, 1)),
            Key::Named(NamedKey::ArrowUp) => self.hover = Hit::Menu(m.step(now, -1)),
            Key::Named(NamedKey::Enter) => {
                let act = now.and_then(|i| m.lines[i].as_ref()).map(|l| l.1.clone());
                return self.choose_line(act, event_loop);
            }
            _ => return self.close_menu(),
        }
        self.look_again();
    }

    /// The focused text field of the browser itself.
    fn bar(&mut self) -> Option<&mut TextField> {
        if self.address.focused {
            return Some(&mut self.address);
        }
        self.find.as_mut().map(|f| &mut f.field).filter(|f| f.focused)
    }

    /// Looks for pages that the user may mean.
    fn suggest(&mut self) {
        let visits = self.profile.history().suggest(&self.address.text, fastshark_engine::time::now(), 7);
        let show = |v: &Visit| {
            let a = v.url.as_str().trim_start_matches("https://").trim_start_matches("www.").trim_end_matches('/');
            (short(&v.title, 120), short(a, 120))
        };
        let shown = visits.iter().map(show).collect();
        self.suggested = (visits, shown, None);
    }

    /// Goes through the pages below the address. `false` if the key is not for
    /// them.
    fn suggestion_key(&mut self, k: &Key) -> bool {
        let (n, now) = (self.suggested.1.len(), self.suggested.2);
        if n == 0 || !self.address.focused {
            return false;
        }
        match k {
            Key::Named(NamedKey::ArrowDown) => {
                self.suggested.2 = now.map_or(Some(0), |i| Some(i + 1)).filter(|i| *i < n);
            }
            Key::Named(NamedKey::ArrowUp) => self.suggested.2 = now.map_or(Some(n - 1), |i| i.checked_sub(1)),
            Key::Named(NamedKey::Escape) => self.suggested = Default::default(),
            Key::Named(NamedKey::Enter) if now.is_some() => self.take_suggestion(now.unwrap_or_default()),
            _ => return false,
        }
        true
    }

    fn take_suggestion(&mut self, i: usize) {
        if let Some(v) = self.suggested.0.get(i).cloned() {
            self.suggested = Default::default();
            self.address.focused = false;
            self.navigate(v.url.into());
        }
    }

    fn find_edited(&mut self) {
        if self.address.focused {
            self.suggest();
        }
        if !self.address.focused && self.bar().is_some() {
            self.find_changed();
        }
    }

    fn shortcut(&mut self, key: &Key, event_loop: &ActiveEventLoop) -> bool {
        let count = self.tabs.len();
        match key {
            Key::Named(NamedKey::Tab) => {
                let step = if self.modifiers.shift_key() { count - 1 } else { 1 };
                self.activate((self.active + step) % count);
            }
            Key::Character(c) => match c.to_lowercase().as_str() {
                "t" if self.modifiers.shift_key() => match self.closed.pop() {
                    Some(u) => self.open_tab(u.into(), true),
                    None => self.restore(),
                },
                "i" if self.modifiers.shift_key() => self.toggle_tools(),
                "j" if self.modifiers.shift_key() => self.open_tools("console"),
                "c" if self.modifiers.shift_key() => self.open_tools("pick"),
                "t" => self.open_tab(internal::start_url().into(), true),
                "w" => self.close_tab(self.active, event_loop),
                "l" => {
                    if self.full.is_some() {
                        self.set_full(false, false);
                    }
                    if let Some(f) = &mut self.find {
                        f.field.focused = false;
                    }
                    self.address.focus();
                }
                "r" => self.reload_or_stop(),
                "q" => event_loop.exit(),
                "+" | "=" => self.set_zoom(self.zoom * 1.1),
                "-" => self.set_zoom(self.zoom / 1.1),
                "0" => self.set_zoom(1.0),
                d => match d.parse::<usize>() {
                    Ok(9) => self.activate(count - 1),
                    Ok(n) if n <= count => self.activate(n - 1),
                    _ => return self.first_for_page(key) || self.page_shortcut(key),
                },
            },
            _ => return false,
        }
        true
    }

    /// Lets the page have a key before the window does something with it.
    fn first_for_page(&mut self, key: &Key) -> bool {
        if self.uses_tools() {
            // It has its own search.
            let is_find = matches!(key, Key::Character(c) if c.eq_ignore_ascii_case("f"));
            if let Some(k) = self.pressed_key.take().filter(|_| is_find) {
                self.tools_input(TabInput::Key(k));
            }
            return is_find;
        }
        const FOR_PAGES: [&str; 9] = ["f", "d", "j", "h", ",", "v", "c", "x", "a"];
        let is_one = matches!(key, Key::Character(c) if FOR_PAGES.contains(&c.to_lowercase().as_str()));
        let t = &self.tabs[self.active];
        let reads = t.site.is_some() && !t.crashed && t.frozen.is_none() && t.dialog.is_none();
        if !is_one || !reads || self.address.focused || self.find.as_ref().is_some_and(|f| f.field.focused) {
            return false;
        }
        if self.stuck().is_some() {
            return false;
        }
        let Some(mut k) = self.pressed_key.take() else { return false };
        self.next_key = self.next_key.wrapping_add(1).max(1);
        k.ask = self.next_key;
        self.keys.push_back((k.ask, Instant::now(), key.clone()));
        if self.keys.len() > 50 {
            self.keys.pop_front();
        }
        self.page_input(TabInput::Key(k));
        true
    }

    /// What the window does with a key that the page has not used.
    fn page_shortcut(&mut self, key: &Key) -> bool {
        let Key::Character(c) = key else { return false };
        match c.to_lowercase().as_str() {
            "f" => self.open_find(),
            "d" => self.toggle_bookmark(),
            "j" => self.open_tab(internal::downloads_url().into(), true),
            "h" => self.open_tab(internal::history_url().into(), true),
            "," => self.open_tab(internal::settings_url().into(), true),
            "v" => self.paste(),
            "c" | "x" => self.copy(c.eq_ignore_ascii_case("x")),
            "a" => self.select_all(),
            _ => return false,
        }
        true
    }

    fn dialog_key(&mut self, e: &KeyEvent) {
        let held = self.modifiers();
        let Some(d) = &mut self.tab().dialog else { return };
        let prompt = d.kind == DialogKind::Prompt;
        match &e.logical_key {
            // From the name to the password, and only then further.
            Key::Named(NamedKey::Enter | NamedKey::Tab) if d.login.as_ref().is_some_and(|l| !l.1.focused) => {
                d.focus_password(true);
            }
            Key::Named(NamedKey::Tab) => d.focus_password(false),
            Key::Named(NamedKey::Enter) => return self.answer_dialog(true),
            Key::Named(NamedKey::Escape) => return self.answer_dialog(false),
            Key::Named(NamedKey::Space) if !prompt => return self.answer_dialog(true),
            Key::Named(n @ (NamedKey::ArrowDown | NamedKey::ArrowUp)) if d.grab.is_some() => {
                if let Some(g) = &mut d.grab {
                    let last = g.choices.0.len().saturating_sub(1);
                    let i = g.choices.1;
                    g.choices.1 = if *n == NamedKey::ArrowDown { (i + 1).min(last) } else { i.saturating_sub(1) };
                }
            }
            k => {
                let field = d.focused();
                if !field.key(edit_key(k), held) {
                    type_into(field, e);
                }
            }
        }
        self.look_again();
    }

    fn modifiers(&self) -> Modifiers {
        let m = &self.modifiers;
        Modifiers { shift: m.shift_key(), ctrl: m.control_key(), alt: m.alt_key(), meta: m.super_key() }
    }

    fn named_key(&self, e: &KeyEvent) -> session::Key {
        let key = match &e.logical_key {
            Key::Named(NamedKey::Space) => " ".into(),
            // The names are the same in the standard for scripts.
            Key::Named(NamedKey::Super) => "Meta".into(),
            Key::Named(n) => format!("{n:?}"),
            Key::Character(c) => c.to_string(),
            Key::Dead(_) => "Dead".into(),
            Key::Unidentified(_) => "Unidentified".into(),
        };
        let code = match e.physical_key {
            PhysicalKey::Code(c) => format!("{c:?}"),
            PhysicalKey::Unidentified(_) => String::new(),
        };
        // With Ctrl it is a command, not a letter.
        let types = !self.command() || self.modifiers.alt_key();
        let text = e.text.as_ref().map(|t| t.to_string()).filter(|t| types && !t.chars().all(char::is_control));
        session::Key { key, code, text, repeat: e.repeat, modifiers: self.modifiers(), ask: 0 }
    }

    fn key(&mut self, e: &KeyEvent, event_loop: &ActiveEventLoop) {
        if self.menu.is_some() {
            return self.menu_key(&e.logical_key, event_loop);
        }
        // AltGr reports Ctrl+Alt on Windows and must keep typing characters.
        if self.command() && !self.modifiers.alt_key() {
            self.pressed_key = Some(self.named_key(e));
            if self.shortcut(&e.logical_key, event_loop) {
                return self.look_again();
            }
        }
        if let Key::Named(k) = &e.logical_key {
            match k {
                NamedKey::F3 if self.find.is_some() => {
                    return self.find_step(if self.modifiers.shift_key() { -1 } else { 1 });
                }
                NamedKey::F3 => return self.open_find(),
                NamedKey::Escape if !self.address.focused && self.find.is_some() => return self.close_find(),
                NamedKey::F12 => return self.toggle_tools(),
                NamedKey::F11 => return self.set_full(self.full.is_none(), false),
                NamedKey::Escape if self.full.is_some_and(|f| f.2) => return self.set_full(false, false),
                NamedKey::F5 => return self.reload_or_stop(),
                NamedKey::ArrowLeft if self.modifiers.alt_key() => return self.go(-1),
                NamedKey::ArrowRight if self.modifiers.alt_key() => return self.go(1),
                NamedKey::BrowserBack => return self.go(-1),
                NamedKey::BrowserForward => return self.go(1),
                _ => {}
            }
        }
        let searching = !self.address.focused;
        let shift = self.modifiers.shift_key();
        let held = self.modifiers();
        if self.suggestion_key(&e.logical_key) {
            return self.look_again();
        }
        let prefs = self.profile.prefs();
        if let Some(a) = self.bar() {
            match &e.logical_key {
                Key::Named(NamedKey::Enter) if searching => return self.find_step(if shift { -1 } else { 1 }),
                Key::Named(NamedKey::Enter) => {
                    let url = internal::address_to_url(&a.text, &prefs);
                    a.focused = false;
                    return self.navigate(url.into());
                }
                Key::Named(NamedKey::Escape) => {
                    self.show_address();
                    self.address.focused = false;
                }
                k => {
                    if !a.key(edit_key(k), held) {
                        type_into(a, e);
                    }
                    self.find_edited();
                }
            }
            self.look_again();
            return;
        }
        let k = self.named_key(e);
        if self.uses_tools() {
            return self.tools_input(TabInput::Key(k));
        }
        if self.tab().dialog.is_some() {
            return self.dialog_key(e);
        }
        if self.stuck().is_some() || self.tab().crashed {
            return;
        }
        if self.tab().frozen.is_some() {
            if matches!(k.key.as_str(), "Enter" | " ") {
                self.thaw();
            }
            return;
        }
        self.page_input(TabInput::Key(k));
    }

    /// Keeps the download progress moving and removes old messages.
    fn watch_notice(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.notice_until.is_some_and(|t| t <= now) {
            (self.notice, self.notice_until, self.resend) = (None, None, None);
            self.look_again();
        }
        if let Some(Notice::Download(d)) = &self.notice
            && self.notice_until.is_none()
        {
            let ended = d.result().is_some();
            self.look_again();
            if !ended {
                return Some(now + Duration::from_millis(250));
            }
            self.notice_until = Some(now + Duration::from_secs(8));
        }
        self.notice_until
    }

    /// Looks whether the visible page still answers.
    fn watch_page(&mut self) -> Option<Instant> {
        let due = self.tabs[self.active].site.as_ref()?.silent_since()? + PATIENCE;
        if due > Instant::now() {
            return Some(due);
        }
        if !self.was_stuck {
            self.look_again();
        }
        self.was_stuck = true;
        // It may come back at any time.
        Some(Instant::now() + Duration::from_secs(1))
    }

    /// Freezes one after the other the tabs that nobody has looked at for
    /// long. Returns when the next one is due.
    fn watch_tabs(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if let Some((id, document, since)) = self.freezing {
            let waits = self.tabs.iter().any(|t| (t.id, t.document) == (id, document) && t.may_rest());
            if waits && since.elapsed() < freeze::PATIENCE {
                return Some(since + freeze::PATIENCE);
            }
            self.freezing = None;
            self.not_yet(id);
        }
        // What is seen in the small window goes on.
        let small = self.small.as_ref().map(|s| s.tab);
        let shares = &self.shares;
        let is_seen = |id| small == Some(id) || shares.iter().any(|s| s.tab == id);
        let due = |t: &Tab| t.rest_at.filter(|_| t.may_rest() && !is_seen(t.id));
        if let Some(t) = self.tabs.iter().find(|t| due(t).is_some_and(|at| at <= now)) {
            t.tell(TabInput::Freeze);
            self.freezing = Some((t.id, t.document, now));
            return Some(now + freeze::PATIENCE);
        }
        self.tabs.iter().filter_map(due).min()
    }

    /// Asks this tab again later: something is playing there, for example.
    fn not_yet(&mut self, id: u64) {
        let at = Instant::now() + self.freeze_after() / 5;
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id && t.rest_at.is_some()) {
            t.rest_at = Some(at);
        }
    }

    /// The process of a page says what it looks like and what is to be kept.
    fn pack(&mut self, index: usize, f: Frozen) {
        let t = &self.tabs[index];
        let (id, document) = (t.id, t.document);
        // Nobody else was asked.
        if self.freezing.is_none_or(|w| (w.0, w.1) != (id, document)) || !t.may_rest() {
            return;
        }
        let (Some(url), proxy) = (t.url().cloned(), self.proxy.clone()) else { return };
        sites::with_stack("freeze", move || {
            let kept = std::panic::catch_unwind(|| freeze::pack(document, &url, &f)).ok().flatten();
            let _ = proxy.send_event(Event::Packed { tab: id, kept: kept.map(Box::new), film: f.film });
        });
    }

    fn packed(&mut self, id: u64, kept: Option<Box<freeze::Kept>>, film: f32) {
        if self.freezing.is_none_or(|w| w.0 != id) {
            return;
        }
        self.freezing = None;
        // The user may have come back in the meantime.
        let ready = |t: &&mut Tab| t.id == id && t.may_rest();
        match (kept, self.tabs.iter_mut().find(ready)) {
            (Some(k), Some(t)) if k.document == t.document => {
                t.freeze(*k, film);
                self.frames.close(id);
            }
            _ => self.not_yet(id),
        }
        os::release_memory();
    }

    /// Finds out how much memory the tab below the mouse uses, once a second.
    fn watch_tip(&mut self) -> Option<Instant> {
        let (id, since) = self.resting?;
        let now = Instant::now();
        let due = self.tip.as_ref().map_or(since + TIP_AFTER, |t| t.2 + Duration::from_secs(1));
        if due > now {
            return Some(due);
        }
        let t = self.tabs.iter().find(|t| t.id == id)?;
        let text = self.memory_of(t);
        if self.tip.as_ref().is_none_or(|t| t.1 != text) {
            self.look_again();
        }
        self.tip = Some((id, text, now));
        Some(now + Duration::from_secs(1))
    }

    fn memory_of(&self, t: &Tab) -> String {
        if let Some(k) = &t.frozen {
            return format!("Lefagyasztva, {}", internal::size(k.size() as u64));
        }
        if t.crashed {
            return "Összeomlott".into();
        }
        let Some(s) = &t.site else { return "Betöltés…".into() };
        let Some(bytes) = os::memory_of(s.process()) else { return "A memória nem mérhető".into() };
        let inside: usize = self.frames.sites_of(t.id).iter().filter_map(|s| os::memory_of(s.process())).sum();
        let bytes = bytes + inside;
        let same = self.tabs.iter().filter(|t| t.site.as_ref().is_some_and(|o| o.id == s.id)).count();
        let size = internal::size(bytes as u64);
        match same {
            0 | 1 => format!("Memória: {size}"),
            n => format!("Memória: {size}, {n} lap közösen"),
        }
    }

    /// Draws at last what was held back.
    fn end_of_grace(&self) -> Option<Instant> {
        let t = &self.tabs[self.active];
        if t.site.is_none() || self.screen.of(t.id, t.document).is_some() {
            return None;
        }
        let due = self.since + GRACE;
        if due <= Instant::now() && due + GRACE > Instant::now() {
            self.look_again();
        }
        (due > Instant::now()).then_some(due)
    }
}

fn url_has_fragment(u: &Url) -> bool {
    u.fragment().is_some()
}

/// Texts of pages may be of any length; the window shows only so much.
fn short(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Scripts may change the address as long as it stays with their origin.
pub fn same_origin(a: &Url, b: &Url) -> bool {
    match a.scheme() {
        "http" | "https" => a.origin() == b.origin(),
        _ => a.scheme() == b.scheme() && a.path() == b.path(),
    }
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title("Fastshark")
            .with_inner_size(LogicalSize::new(1180.0, 800.0))
            .with_min_inner_size(LogicalSize::new(360.0, 240.0));
        let created = event_loop.create_window(attributes).map_err(|e| e.to_string()).and_then(|w| {
            let w = Arc::new(w);
            let s = softbuffer::Surface::new(&self.context, w.clone()).map_err(|e| e.to_string())?;
            Ok((w, s))
        });
        match created {
            Ok(w) => {
                self.window = Some(w);
                self.measure_screen();
                self.show_address();
                self.look_again();
            }
            Err(e) => {
                self.failure = Some(format!("az ablak nem hozható létre: {e}"));
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
        self.save_at.get_or_insert_with(|| Instant::now() + SAVE_AFTER);
        match event {
            Event::Saving(Ok(file)) => {
                self.notice = Some(Notice::Download(file));
                self.notice_until = None;
                self.look_again();
            }
            Event::Saving(Err(why)) => self.say("Nem menthető", &short(&why, 200)),
            Event::Picked { page, files } => self.picked(page, files),
            Event::Dropped { page: (id, doc), at: (x, y), files } => match files {
                Ok(files) => {
                    if let Some(t) = self.tabs.iter_mut().find(|t| (t.id, t.document) == (id, doc)) {
                        t.touched = Some(Instant::now());
                        t.tell(TabInput::Dropped(x, y, files));
                    }
                }
                Err(why) => self.say("Nem adható át", &why),
            },
            Event::Packed { tab, kept, film } => self.packed(tab, kept, film),
            Event::Called(urls) => {
                let last = urls.len().saturating_sub(1);
                for (i, u) in urls.into_iter().enumerate() {
                    self.open_tab(u.into(), i == last);
                }
                if let Some((w, _)) = &self.window {
                    w.set_minimized(false);
                    w.focus_window();
                }
                self.look_again();
            }
            Event::Downloading { tab, load, file } => self.downloading(tab, load, file, event_loop),
            Event::Arrived { tab, load, document, site } => self.arrived(tab, load, document, site),
            Event::Site(sites::Event { site, what }) => match what {
                What::Message(m, _ticket) => self.message(site, *m),
                What::Gone => self.gone(site),
                What::Framed(a) => {
                    self.frames.arrived(*a);
                    self.look_again();
                }
            },
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, _: StartCause) {
        if self.exit_at.is_some_and(|t| t <= Instant::now()) {
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.watch_small(event_loop);
        self.watch_full();
        let id = self.tabs[self.active].id;
        let is_for_page = self.has_keyboard && self.bar().is_none() && !self.uses_tools();
        self.fit_tools();
        self.frames.set_active(is_for_page.then_some(id));
        self.drop_files();
        if self.was_stuck && self.stuck().is_none() {
            self.was_stuck = false;
            self.look_again();
        }
        if self.save_at.is_some_and(|t| t <= Instant::now()) {
            self.save_at = None;
            self.save_all();
        }
        let next = [
            self.save_at,
            self.refresh(),
            self.watch_notice(),
            self.watch_page(),
            self.end_of_grace(),
            self.exit_at,
            self.watch_tabs(),
            self.watch_shares(),
            self.watch_tip(),
        ]
        .into_iter()
        .flatten()
        .min();
        event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window.as_ref().is_none_or(|(w, _)| w.id() != id) {
            let Some(s) = self.small.as_mut().filter(|s| s.window.id() == id) else { return };
            let tab = s.tab;
            match s.event(&event) {
                Some(small::Wish::Close) => self.end_small(true),
                Some(small::Wish::Back) => {
                    self.end_small(false);
                    if let Some(i) = self.tabs.iter().position(|t| t.id == tab) {
                        self.activate(i);
                    }
                    if let Some((w, _)) = &self.window {
                        w.set_minimized(false);
                        w.focus_window();
                    }
                }
                None => {}
            }
            return;
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.draw() {
                    self.failure = Some(format!("a rajzolás nem sikerült: {e}"));
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::ThemeChanged(_) => {
                self.redraw();
            }
            WindowEvent::Focused(on) => self.has_keyboard = on,
            WindowEvent::DroppedFile(path) => self.dropped.push(path),
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                self.key(&event, event_loop);
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
                if self.bar().is_none() && self.tab().dialog.is_none() {
                    let k = self.named_key(&event);
                    let id = self.tab().id;
                    if self.uses_tools() {
                        self.tools_input(TabInput::KeyUp(k));
                    } else {
                        self.frames.input(id, TabInput::KeyUp(k));
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let old = std::mem::replace(&mut self.mouse, position);
                let id = self.tabs[self.active].id;
                self.shares.iter_mut().filter(|s| s.tab == id).for_each(Share::changed);
                if self.tools.as_ref().is_some_and(|t| t.dragging) {
                    self.drag_tools();
                } else if self.dragging
                    && let Some(c) = self.chrome()
                {
                    let dy = c.drag_to_scroll((position.y - old.y) as f32, self.scroll_state());
                    self.tab().tell(TabInput::ScrollBy(dy, false));
                } else if let Some((id, from)) = self.held {
                    // A click is never quite still.
                    if (position.x - from).abs() > 8.0 {
                        self.held = Some((id, f64::INFINITY));
                        self.drag_tab(id);
                    }
                } else if let Some(from) = self.marking.filter(|_| (position.x - old.x).abs() >= 1.0) {
                    let at = self.address_place();
                    self.address.go(from, false);
                    self.address.go(at, true);
                    self.look_again();
                } else {
                    let before = self.hover;
                    self.update_hover();
                    if self.hover == Hit::Thaw && before != Hit::Thaw {
                        self.thaw();
                    }
                    let held = self.tools.as_ref().is_some_and(|t| t.pressed);
                    if (self.hover == Hit::Tools || held) && !self.pressed {
                        self.tools_mouse(MouseKind::Move, 0);
                    } else if before == Hit::Tools {
                        self.tools_mouse(MouseKind::Leave, 0);
                    }
                    // While the button is held, the page also hears of moves outside.
                    if held {
                        // Only the inspector does.
                    } else if self.hover == Hit::Page || self.pressed {
                        self.page_mouse(MouseKind::Move, 0);
                    } else if before == Hit::Page {
                        self.page_mouse(MouseKind::Leave, 0);
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.mouse = PhysicalPosition::new(-1.0, -1.0);
                self.update_hover();
                self.page_mouse(MouseKind::Leave, 0);
                self.tools_mouse(MouseKind::Leave, 0);
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => self.press(button, event_loop),
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. } => {
                self.release();
            }
            WindowEvent::MouseInput { state: ElementState::Released, button, .. } => {
                let b = match button {
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                if self.hover == Hit::Page && self.menu.is_none() {
                    self.page_mouse(MouseKind::Up, b);
                } else if self.hover == Hit::Tools && self.menu.is_none() {
                    self.tools_mouse(MouseKind::Up, b);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let k = self.page_scale();
                let (dx, dy, whole) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        // Parts of a step come from a pad.
                        let whole = x.fract() == 0.0 && y.fract() == 0.0;
                        (x * 100.0 / self.zoom, y * 100.0 / self.zoom, whole)
                    }
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32 / k, p.y as f32 / k, false),
                };
                if self.command() {
                    self.set_zoom(self.zoom * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 });
                } else if self.menu.is_some() {
                    self.close_menu();
                } else if self.hover == Hit::Tools {
                    self.tools_wheel(delta);
                } else if !matches!(self.hover, Hit::Dialog | Hit::Choice(_)) {
                    let ((x, y), modifiers) = (self.page_point(), self.modifiers());
                    let id = self.tab().id;
                    self.frames.input(
                        id,
                        TabInput::Wheel { n: 0, x, y, dx: -dx, dy: -dy, smooth: whole && os::animates(), modifiers },
                    );
                    if let Some(s) = &self.tab().site {
                        s.ask();
                    }
                }
            }
            _ => {}
        }
    }
}

fn seal_text(url: &Url, good: bool, seal: Option<&Seal>) -> String {
    let host = url.host_str().unwrap_or_default();
    if !good {
        return format!(
            "{host}\nA kapcsolat nem titkosított: amit itt beírsz, azt más is elolvashatja vagy átírhatja. Jelszót és \
             bankkártyaszámot ne adj meg."
        );
    }
    let Some(Seal { certificate: c, http, tls }) = seal else {
        return format!(
            "{host}\nA kapcsolat titkosított. Az oldal a gépen tárolt másolatból jött; a részletekhez töltsd újra."
        );
    };
    let day = |d: (u16, u8, u8)| format!("{}. {:02}. {:02}.", d.0, d.1, d.2);
    let owner = c.owner.as_ref().map_or(String::new(), |o| format!("Tulajdonos: {o}\n"));
    let (from, until) = (day(c.from), day(c.until));
    let tls = tls.map_or(String::new(), |v| format!("TLS 1.{}, ", v % 10));
    let http = if *http == 1 { "1.1".to_string() } else { http.to_string() };
    let how = format!("A kapcsolat titkosított ({tls}HTTP/{http}).");
    format!("{host}\n{how}\n{owner}Igazolta: {}\nÉrvényes: {from} – {until}", c.issuer)
}

/// Asks for a name and a password, and says who wants to have them.
fn login_dialog(url: &Url, realm: &str) -> Dialog {
    let who = url.host_str().unwrap_or_default();
    let mut text = format!("A(z) {who} nevet és jelszót kér ehhez: „{}”.", short(realm, 100));
    if url.scheme() != "https" {
        text += "\nA kapcsolat nem titkosított, más is elolvashatja.";
    }
    let mut field = TextField::default();
    field.focus();
    let login = Some((url.clone(), TextField::default()));
    Dialog { id: 0, kind: DialogKind::Prompt, text, field, login, grab: None, frame: None }
}

/// Keys that text fields know, by the names that scripts have for them.
/// Puts what a key types into a field. Keys like Ctrl type nothing, and must not
/// replace what is selected with that.
fn type_into(field: &mut TextField, e: &KeyEvent) {
    let text: String = e.text.iter().flat_map(|t| t.chars()).filter(|c| !c.is_control()).collect();
    if !text.is_empty() {
        field.insert(&text);
    }
}

fn edit_key(k: &Key) -> &str {
    match k {
        Key::Named(NamedKey::ArrowLeft) => "ArrowLeft",
        Key::Named(NamedKey::ArrowRight) => "ArrowRight",
        Key::Named(NamedKey::Home) => "Home",
        Key::Named(NamedKey::End) => "End",
        Key::Named(NamedKey::Backspace) => "Backspace",
        Key::Named(NamedKey::Delete) => "Delete",
        Key::Character(c) => c,
        _ => "",
    }
}
