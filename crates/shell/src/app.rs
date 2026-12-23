//! The window: events in, pixels out. Sleeps whenever nothing happens.

use crate::chrome::{self, Chrome, Hit, Overlays, TextField};
use crate::internal;
use crate::profile::Profile;
use crate::tab::{Field, Tab};
use fastshark_engine::css::color::Color;
use fastshark_engine::dom::NodeId;
use fastshark_engine::downloads::Download;
use fastshark_engine::paint::{Canvas, Painter, Rect};
use fastshark_engine::select::{Place, Text};
use fastshark_engine::state::{self, Control};
use fastshark_engine::{Engine, Error, Navigation, Page, STACK_SIZE, State, Url, View, Viewport, page};
use std::num::NonZeroU32;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Theme, Window, WindowId};

const SELECTION: Color = Color(0x552F_8FD8);
const MATCH: Color = Color(0x88FF_8C1A);
const OTHER_MATCH: Color = Color(0x66FF_E01A);

/// Background tabs give their layout back after this long.
const HIBERNATE_AFTER: Duration = Duration::from_secs(30);

enum Event {
    Loaded {
        tab: u64,
        load: u64,
        page: Arc<Page>,
        view: Option<View>,
    },
    /// The address led to a file instead of a page.
    Downloading {
        tab: u64,
        load: u64,
        file: Arc<Download>,
    },
    /// Images arrived or were decoded.
    Changed,
}

/// Searching in the page.
#[derive(Default)]
struct Find {
    field: TextField,
    current: usize,
    count: usize,
}

/// The box in the corner.
enum Notice {
    Text(String, String),
    Download(Arc<Download>),
}

/// The left button went down on the page.
struct Press {
    at: PhysicalPosition<f64>,
    link: Option<(NodeId, Url)>,
    /// The mouse moved far enough to select text.
    dragged: bool,
}

type Surface = softbuffer::Surface<OwnedDisplayHandle, Arc<Window>>;

struct App {
    engine: Arc<Engine>,
    profile: Arc<Profile>,
    proxy: EventLoopProxy<Event>,
    context: softbuffer::Context<OwnedDisplayHandle>,
    window: Option<(Arc<Window>, Surface)>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    address: TextField,
    modifiers: ModifiersState,
    mouse: PhysicalPosition<f64>,
    hover: Hit,
    /// Link under the mouse.
    link: Option<(NodeId, Url)>,
    /// Form control under the mouse.
    control: Option<(NodeId, Control)>,
    cursor: CursorIcon,
    press: Option<Press>,
    /// Time, place and number of quick successive clicks.
    clicks: (Instant, PhysicalPosition<f64>, u32),
    find: Option<Find>,
    notice: Option<Notice>,
    notice_until: Option<Instant>,
    /// Reloading this tab once more sends the form again.
    resend: Option<u64>,
    /// Addresses of closed tabs, for reopening them.
    closed: Vec<Url>,
    /// The scroll bar is held.
    dragging: bool,
    zoom: f32,
    clipboard: Option<arboard::Clipboard>,
    /// After resizing, other images may be visible.
    images_due: Option<Instant>,
    exit_at: Option<Instant>,
    failure: Option<String>,
}

pub fn run(engine: Engine, profile: Profile, urls: Vec<Url>, exit_after: Option<f32>) -> Result<(), String> {
    // Missing system libraries make this panic on Linux instead of returning an error.
    let event_loop = std::panic::catch_unwind(|| EventLoop::<Event>::with_user_event().build())
        .map_err(|_| "hiányzik egy rendszerkönyvtár. Debian és Ubuntu alatt: sudo apt install libxkbcommon-x11-0")?
        .map_err(|e| format!("nincs grafikus felület: {e}"))?;
    let context = softbuffer::Context::new(event_loop.owned_display_handle()).map_err(|e| e.to_string())?;
    let proxy = event_loop.create_proxy();
    // The proxy is not `Sync` on every platform.
    let wake = Mutex::new(proxy.clone());
    engine.images.decode_in_background(move || {
        if let Ok(p) = wake.lock() {
            let _ = p.send_event(Event::Changed);
        }
    });
    let mut app = App {
        engine: Arc::new(engine),
        profile: Arc::new(profile),
        proxy,
        context,
        window: None,
        tabs: Vec::new(),
        active: 0,
        next_id: 0,
        address: TextField::default(),
        modifiers: ModifiersState::empty(),
        mouse: PhysicalPosition::new(-1.0, -1.0),
        hover: Hit::Nothing,
        link: None,
        control: None,
        cursor: CursorIcon::Default,
        press: None,
        clicks: (Instant::now(), PhysicalPosition::new(-100.0, -100.0), 0),
        find: None,
        notice: None,
        notice_until: None,
        resend: None,
        closed: Vec::new(),
        dragging: false,
        zoom: 1.0,
        clipboard: None,
        images_due: None,
        exit_at: exit_after.map(|s| Instant::now() + Duration::from_secs_f32(s)),
        failure: None,
    };
    let urls = if urls.is_empty() { vec![internal::start_url()] } else { urls };
    for u in urls {
        app.open_tab(u.into(), true);
    }
    app.active = 0;
    app.show_address();
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    app.profile.save(&app.engine);
    app.engine.net.downloads.stop();
    app.failure.map_or(Ok(()), Err)
}

impl App {
    fn next(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn chrome(&self) -> Option<Chrome> {
        let (w, _) = self.window.as_ref()?;
        let size = w.inner_size();
        Some(Chrome { width: size.width as i32, height: size.height as i32, scale: w.scale_factor() as f32 })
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

    fn redraw(&self) {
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
        self.tabs.push(tab);
        let index = self.tabs.len() - 1;
        if activate {
            self.activate(index);
        }
        self.load(index, false);
    }

    fn activate(&mut self, index: usize) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.hidden_since = Instant::now();
        }
        self.active = index.min(self.tabs.len() - 1);
        self.link = None;
        self.press = None;
        self.show_address();
        self.redraw();
    }

    fn show_address(&mut self) {
        let text = match self.tab().url() {
            Some(u) if u.as_str() != internal::START => u.to_string(),
            _ => String::new(),
        };
        self.address.set(&text);
        if text.is_empty() {
            self.address.focus();
        }
        if let Some((w, _)) = &self.window {
            w.set_title(&format!("{} – Fastshark", self.tabs[self.active].title()));
        }
    }

    fn close_tab(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        let tab = self.tabs.remove(index);
        if let Some(u) = tab.url().filter(|u| u.as_str() != internal::START) {
            self.closed.push(u.clone());
        }
        if self.tabs.is_empty() {
            event_loop.exit();
            return;
        }
        if index < self.active || self.active == self.tabs.len() {
            self.active -= 1;
        }
        self.activate(self.active);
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
        if let (Some(old), Some(_)) = (current.url().cloned(), &current.page)
            && to.post.is_none()
            && same(&old, &url)
        {
            // Still the same page, even if a form led to it.
            let answer = current.history[current.position].answer.clone();
            current.push(to);
            current.history[current.position].answer = answer;
            self.scroll_to_fragment(&url);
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
        let load = self.next();
        let t = self.tab();
        match t.history[t.position].answer.clone() {
            // Going back must not send a form again.
            Some(page) => {
                t.loading = Some(load);
                let id = t.id;
                self.loaded(id, load, page, None);
            }
            None => self.load(self.active, false),
        }
    }

    fn load(&mut self, index: usize, reload: bool) {
        let load = self.next();
        let viewport = self.viewport();
        let tab = &mut self.tabs[index];
        let Some(entry) = tab.history.get(tab.position) else { return };
        let to = Navigation { reload, ..entry.to.clone() };
        tab.loading = Some(load);
        tab.refresh = None;
        if matches!(self.notice, Some(Notice::Text(..))) {
            (self.notice, self.notice_until, self.resend) = (None, None, None);
        }
        let (engine, profile, proxy, id) = (self.engine.clone(), self.profile.clone(), self.proxy.clone(), tab.id);
        let work = move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| internal::open(&engine, &profile, &to)));
            let internal = || Err("Belső hiba történt az oldal feldolgozása közben.".to_string().into());
            let page = match result.unwrap_or_else(|_| internal()) {
                Ok(p) => p,
                Err(Error::Failed(why)) => page::error_page(&engine, &to.url, &why),
                Err(Error::Download(file)) => {
                    let _ = proxy.send_event(Event::Downloading { tab: id, load, file });
                    return;
                }
            };
            // Lay it out here already, so the window never waits for it.
            let view = Some(page.view(&engine, viewport, &Default::default()));
            let _ = proxy.send_event(Event::Loaded { tab: id, load, page: page.clone(), view });
            load_resources(&engine, &page, viewport, &Default::default(), &proxy);
        };
        let spawned = std::thread::Builder::new().name("load".into()).stack_size(STACK_SIZE).spawn(work);
        if spawned.is_err() {
            tab.loading = None;
        }
        self.redraw();
    }

    fn waiting_tab(&self, id: u64, load: u64) -> Option<usize> {
        // Otherwise closed, or navigated elsewhere in the meantime.
        self.tabs.iter().position(|t| t.id == id && t.loading == Some(load))
    }

    fn loaded(&mut self, id: u64, load: u64, page: Arc<Page>, view: Option<View>) {
        let Some(index) = self.waiting_tab(id, load) else { return };
        let tab = &mut self.tabs[index];
        tab.loading = None;
        let entry = &mut tab.history[tab.position];
        let fragment = entry.to.url.fragment().map(str::to_string);
        entry.to.url = page.url.clone(); // redirects
        entry.to.url.set_fragment(fragment.as_deref());
        if page.posted {
            entry.answer = Some(page.clone());
        } else {
            entry.to.post = None;
        }
        tab.scroll = entry.scroll;
        let (url, fresh) = (entry.to.url.clone(), entry.scroll == 0.0);
        tab.refresh = page
            .refresh
            .as_ref()
            // A page that sends the visitor to itself must not keep the computer busy.
            .map(|(s, u)| (if *u == page.url { s.max(1.0) } else { *s }, u))
            .map(|(s, u)| (Instant::now() + Duration::from_secs_f32(s), u.clone()));
        tab.page = Some(page);
        tab.view = view;
        tab.scrolls.clear();
        tab.state = Default::default();
        tab.field = None;
        tab.selection = None;
        if index == self.active {
            self.link = None;
            self.press = None;
            if !self.address.focused || url.as_str() != internal::START {
                self.show_address();
            }
            self.ensure_view();
            if fresh {
                self.scroll_to_fragment(&url);
            }
            self.update_hover();
        }
        self.redraw();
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
        self.redraw();
    }

    fn say(&mut self, title: &str, detail: &str) {
        self.notice = Some(Notice::Text(title.into(), detail.into()));
        self.notice_until = Some(Instant::now() + Duration::from_secs(6));
        self.redraw();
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
            entry.scroll = if entry.to.url == url { t.scroll } else { 0.0 };
            entry.to = Navigation { referrer: Some(entry.to.url.clone()), ..url.into() };
            entry.answer = None;
            self.load(i, true);
        }
        self.tabs.iter().filter(|t| t.loading.is_none()).filter_map(|t| t.refresh.as_ref().map(|r| r.0)).min()
    }

    fn scroll_to_fragment(&mut self, url: &Url) {
        let Some(name) = url.fragment() else { return };
        self.ensure_view();
        if let Some(v) = &self.tab().view
            && let Some(y) = v.page.anchor(name).and_then(|n| v.layout.offset_of(n, &v.page.doc))
        {
            self.scroll_to(y);
        }
    }

    // ---- Page view ----

    /// Makes sure the active tab has a layout for the current window size.
    fn ensure_view(&mut self) {
        let viewport = self.viewport();
        let engine = self.engine.clone();
        let tab = self.tab();
        let current = tab
            .view
            .as_ref()
            .is_some_and(|v| v.layout.viewport == viewport && !v.is_outdated() && v.state == tab.state);
        if !current && let Some(p) = &tab.page {
            let resized = tab.view.as_ref().is_some_and(|v| v.layout.viewport != viewport);
            tab.view = Some(p.view(&engine, viewport, &tab.state));
            tab.scroll = tab.scroll.min(tab.max_scroll(viewport.height));
            let missing = tab.view.as_ref().is_some_and(|v| v.missing);
            if resized {
                self.images_due = Some(Instant::now() + Duration::from_millis(300));
            } else if missing {
                self.images_due = Some(Instant::now());
            }
        }
    }

    fn scroll_to(&mut self, y: f32) {
        let height = self.viewport().height;
        let max = self.tab().max_scroll(height);
        let y = y.clamp(0.0, max);
        if y != self.tab().scroll {
            self.tab().scroll = y;
            self.update_hover();
            self.redraw();
        }
    }

    /// Scrolls the box under the mouse. Returns false if there is none that
    /// can move in this direction.
    fn scroll_inner(&mut self, dy: f32) -> bool {
        let Some(chrome) = self.chrome().filter(|_| self.hover == Hit::Page) else { return false };
        let k = self.page_scale();
        let at = (self.mouse.x as f32 / k, (self.mouse.y as f32 - chrome.page_area().y0 as f32) / k);
        let sideways = self.modifiers.shift_key();
        let t = self.tab();
        let Some(v) = &t.view else { return false };
        for (node, (max_x, max_y)) in v.layout.hit(at.0, at.1, t.scroll, &t.scrolls).scrollers {
            let (x, y) = t.scrolls.get(&node).copied().unwrap_or_default();
            // Boxes that only overflow sideways also follow a plain wheel with Shift.
            let new = if sideways { ((x + dy).clamp(0.0, max_x), y) } else { (x, (y + dy).clamp(0.0, max_y)) };
            if new != (x, y) {
                t.scrolls.insert(node, new);
                self.update_hover();
                self.redraw();
                return true;
            }
        }
        false
    }

    fn scroll_by(&mut self, dy: f32) {
        self.scroll_to(self.tabs[self.active].scroll + dy);
    }

    fn overlays(&self) -> Overlays {
        Overlays { find: self.find.is_some(), notice: self.notice.is_some() }
    }

    fn scroll_state(&self) -> (f32, f32, f32) {
        let t = &self.tabs[self.active];
        (t.scroll, t.view.as_ref().map_or(0.0, |v| v.layout.height), self.viewport().height)
    }

    // ---- Selecting and searching ----

    /// Mouse position in CSS pixels, relative to the page area.
    fn page_point(&self) -> (f32, f32) {
        let k = self.page_scale();
        let top = self.chrome().map_or(0, |c| c.page_area().y0);
        (self.mouse.x as f32 / k, (self.mouse.y as f32 - top as f32) / k)
    }

    /// The words of the page, and the one under the mouse.
    fn text(&mut self) -> Option<(Text, Option<Place>)> {
        self.ensure_view();
        let (x, y) = self.page_point();
        let t = &self.tabs[self.active];
        let v = t.view.as_ref()?;
        let text = v.text(t.scroll, &t.scrolls);
        let place = v.with_fonts(&self.engine, |f| text.at(x, y, f));
        Some((text, place))
    }

    fn start_selecting(&mut self) {
        let (time, at, n) = self.clicks;
        let near = (at.x - self.mouse.x).abs() < 5.0 && (at.y - self.mouse.y).abs() < 5.0;
        let n = if near && time.elapsed() < Duration::from_millis(450) { n % 3 + 1 } else { 1 };
        self.clicks = (Instant::now(), self.mouse, n);
        self.press = Some(Press { at: self.mouse, link: self.link.clone(), dragged: n > 1 });
        let Some((text, Some(place))) = self.text() else { return };
        let extend = self.modifiers.shift_key();
        let t = self.tab();
        t.selection = match (n, t.selection) {
            (1, Some((from, _))) if extend => Some((from, place)),
            (1, _) => Some((place, place)),
            (2, _) => Some(text.word_around(place)),
            _ => Some(text.block_around(place)),
        };
        self.redraw();
    }

    fn drag(&mut self) {
        let Some(p) = &mut self.press else { return };
        let moved = (p.at.x - self.mouse.x).abs().max((p.at.y - self.mouse.y).abs());
        if !p.dragged && moved < 4.0 {
            return;
        }
        p.dragged = true;
        // Beyond the edge the page moves along.
        let (y, height) = (self.page_point().1, self.viewport().height);
        if y < 0.0 || y > height {
            self.scroll_by(if y < 0.0 { y.max(-60.0) } else { (y - height).min(60.0) });
        }
        let Some((_, Some(place))) = self.text() else { return };
        if let Some(s) = &mut self.tab().selection {
            s.1 = place;
        }
        self.redraw();
    }

    fn release(&mut self) {
        self.dragging = false;
        let Some(p) = self.press.take() else { return };
        let t = self.tab();
        if t.selection.is_some_and(|(a, b)| a == b) {
            t.selection = None;
        }
        if let Some((node, url)) = p.link.filter(|_| !p.dragged) {
            self.click_link(node, url, false);
        }
    }

    fn selected_text(&mut self) -> Option<String> {
        let (a, b) = self.tab().selection?;
        Some(self.text()?.0.copy(a.min(b), a.max(b))).filter(|s| !s.is_empty())
    }

    /// Goes `step` matches further and scrolls there.
    fn find_step(&mut self, step: isize) {
        let Some((text, _)) = self.text() else { return };
        let Some(f) = &mut self.find else { return };
        let found = text.find(&f.field.text);
        f.count = found.len();
        if found.is_empty() {
            self.redraw();
            return;
        }
        f.current = (f.current as isize + step).rem_euclid(found.len() as isize) as usize;
        let w = &text.words[found[f.current].0.word];
        let (y, h) = (w.y, w.h);
        let height = self.viewport().height;
        if y < 50.0 || y + h > height - 20.0 {
            self.scroll_by(y - height / 3.0);
        }
        self.redraw();
    }

    /// A new search starts at what is on the screen.
    fn find_changed(&mut self) {
        let Some((text, _)) = self.text() else { return };
        if let Some(f) = &mut self.find {
            let found = text.find(&f.field.text);
            f.current = found.iter().position(|(a, _)| text.words[a.word].y >= 0.0).unwrap_or(0);
            self.find_step(0);
        }
    }

    fn open_find(&mut self) {
        let selected = self.selected_text().filter(|s| s.len() < 100 && !s.contains('\n'));
        self.address.focused = false;
        let f = self.find.get_or_insert_default();
        if let Some(s) = selected {
            f.field.set(&s);
        }
        f.field.focus();
        self.find_changed();
        self.redraw();
    }

    /// Leaves the current match selected.
    fn close_find(&mut self) {
        let text = self.text();
        if let (Some(f), Some((text, _))) = (self.find.take(), text)
            && let Some(m) = text.find(&f.field.text).get(f.current)
        {
            self.tab().selection = Some(*m);
        }
        self.redraw();
    }

    fn toggle_bookmark(&mut self) {
        let t = self.tab();
        let Some(url) = t.url().filter(|u| u.scheme() != "fastshark").cloned() else { return };
        let title = t.title();
        let add = !self.profile.is_bookmarked(&url);
        match self.profile.set_bookmark(&url, add.then_some(&title)) {
            Ok(()) => self.redraw(),
            Err(why) => self.say("Könyvjelző", &why),
        }
    }

    fn update_hover(&mut self) {
        let Some(chrome) = self.chrome() else { return };
        let (x, y) = (self.mouse.x as i32, self.mouse.y as i32);
        let hit = if x < 0 || y < 0 {
            Hit::Nothing
        } else {
            chrome.hit(x, y, self.tabs.len(), self.scroll_state(), self.overlays())
        };
        let mut link = None;
        let mut node = None;
        let mut control = None;
        let mut on_text = false;
        if hit == Hit::Page {
            let k = self.page_scale();
            let t = &self.tabs[self.active];
            if let Some(v) = &t.view {
                let py = (y - chrome.page_area().y0) as f32 / k;
                node = v.layout.hit(x as f32 / k, py, t.scroll, &t.scrolls).node;
                link = node.and_then(|n| v.page.link(n).map(|u| (n, u)));
                on_text = node.is_some_and(|n| v.page.doc.tag(n).is_none());
                control = node.and_then(|n| state::control_at(&v.page.doc, n));
            }
        }
        // `:hover` rules only cost something where they change the page.
        let t = self.tab();
        if let Some(v) = &t.view
            && t.state.hover != node
            && v.cost < Duration::from_millis(60)
            && v.page.reacts_to(t.state.hover, node)
        {
            Arc::make_mut(&mut t.state).hover = node;
            self.redraw();
        }
        self.control = control;
        let shape = match (hit, &link, control) {
            (Hit::Address | Hit::FindField, ..) | (Hit::Page, None, Some((_, Control::Text { .. }))) => {
                CursorIcon::Text
            }
            (Hit::Page, Some(_), _) | (Hit::Page, _, Some(_)) => CursorIcon::Pointer,
            (Hit::Page, ..) if on_text || self.press.as_ref().is_some_and(|p| p.dragged) => CursorIcon::Text,
            _ => CursorIcon::Default,
        };
        if shape != self.cursor {
            self.cursor = shape;
            if let Some((w, _)) = &self.window {
                w.set_cursor(shape);
            }
        }
        if hit != self.hover || link != self.link {
            self.hover = hit;
            self.link = link;
            self.redraw();
        }
    }

    fn draw(&mut self) -> Result<(), String> {
        self.ensure_view();
        let Some(chrome) = self.chrome() else { return Ok(()) };
        let (Some(w), Some(h)) = (NonZeroU32::new(chrome.width as u32), NonZeroU32::new(chrome.height as u32)) else {
            return Ok(()); // minimized
        };
        let scale = self.page_scale();
        let scroll = self.scroll_state();
        let current = &self.tabs[self.active];
        // Coloured areas over the text: `(rectangle, colour)`.
        let mut marks: Vec<([f32; 4], Color)> = Vec::new();
        if let Some(v) = &current.view
            && (current.selection.is_some() || self.find.is_some())
        {
            let text = v.text(current.scroll, &current.scrolls);
            let height = self.viewport().height;
            v.with_fonts(&self.engine, |fonts| {
                if let Some(f) = &mut self.find {
                    let found = text.find(&f.field.text);
                    f.count = found.len();
                    f.current = f.current.min(f.count.saturating_sub(1));
                    for (i, (a, b)) in found.into_iter().enumerate() {
                        let w = &text.words[a.word];
                        if w.y < height && w.y + w.h > 0.0 {
                            let color = if i == f.current { MATCH } else { OTHER_MATCH };
                            marks.extend(text.rects(a, b, fonts).into_iter().map(|r| (r, color)));
                        }
                    }
                }
                if let Some((a, b)) = current.selection {
                    marks.extend(text.rects(a.min(b), a.max(b), fonts).into_iter().map(|r| (r, SELECTION)));
                }
            });
        }
        let notice = self.notice.as_ref().map(|n| match n {
            Notice::Text(title, detail) => (title.clone(), detail.clone(), None),
            Notice::Download(d) => {
                let done = d.done.load(Ordering::Relaxed) as f32;
                let part = d.total.filter(|_| d.result().is_none()).map(|t| done / t.max(1) as f32);
                (d.name(), internal::progress(d), part)
            }
        });
        let titles: Vec<_> = self.tabs.iter().map(|t| (t.title(), t.loading.is_some())).collect();
        let tab = &self.tabs[self.active];
        let state = chrome::State {
            tabs: &titles,
            active: self.active,
            address: &self.address,
            can_back: tab.can_go(-1),
            can_forward: tab.can_go(1),
            loading: tab.loading.is_some(),
            hover: self.hover,
            scroll,
            link: self.link.as_ref().map(|(_, u)| u.as_str()),
            bookmarked: tab.url().is_some_and(|u| self.profile.is_bookmarked(u)),
            find: self.find.as_ref().map(|f| chrome::Find { field: &f.field, current: f.current, count: f.count }),
            notice: notice.as_ref().map(|(title, detail, progress)| chrome::Notice {
                title,
                detail,
                progress: *progress,
            }),
        };
        let Some((window, surface)) = &mut self.window else { return Ok(()) };
        let theme = if window.theme() == Some(Theme::Dark) { chrome::DARK } else { chrome::LIGHT };
        surface.resize(w, h).map_err(|e| e.to_string())?;
        let mut buffer = surface.buffer_mut().map_err(|e| e.to_string())?;
        let mut canvas = Canvas::new(&mut buffer, w.get(), h.get());
        let area = chrome.page_area();
        match &tab.view {
            Some(v) => {
                let hover = self.link.as_ref().map(|(n, _)| *n);
                let p = Painter {
                    fonts: &self.engine.fonts,
                    images: &self.engine.images,
                    layout: &v.layout,
                    scale,
                    hover,
                    scrolls: &tab.scrolls,
                };
                p.page(&mut canvas, tab.scroll, area);
                let old = canvas.push_clip(area);
                for ([x, y, w, h], color) in marks {
                    let px = |v: f32| (v * scale).round() as i32;
                    let top = area.y0 + px(y);
                    canvas.fill(Rect { x0: px(x), y0: top, x1: px(x + w), y1: top + px(h) }, color);
                }
                canvas.clip = old;
            }
            None => canvas.fill(area, fastshark_engine::css::color::Color::WHITE),
        }
        chrome.paint(&mut canvas, &self.engine.fonts, &theme, &state);
        window.pre_present_notify();
        buffer.present().map_err(|e| e.to_string())
    }

    // ---- Input ----

    fn follow(&mut self, mut to: Navigation, new_tab: bool) {
        // Web pages must not open local files or built-in pages.
        let from = self.tab().url().map(|u| u.scheme().to_string()).unwrap_or_default();
        if !matches!(to.url.scheme(), "http" | "https") && matches!(from.as_str(), "http" | "https")
            || matches!(to.url.scheme(), "javascript" | "mailto" | "tel")
        {
            return;
        }
        if from == "fastshark" {
            to.referrer = None; // the same as typing the address
        }
        if new_tab { self.open_tab(to, false) } else { self.navigate(to) }
    }

    fn click_link(&mut self, node: NodeId, url: Url, new_tab: bool) {
        let Some(page) = self.tab().page.clone() else { return };
        let target = page.doc.closest(node, "a").and_then(|a| page.doc.attr(a, "target"));
        let new_tab = new_tab || self.command() || target == Some("_blank");
        self.follow(Navigation { referrer: Some(page.url.clone()), ..url.into() }, new_tab);
    }

    fn press(&mut self, button: MouseButton, event_loop: &ActiveEventLoop) {
        self.update_hover();
        match (button, self.hover) {
            (MouseButton::Back, _) => self.go(-1),
            (MouseButton::Forward, _) => self.go(1),
            (MouseButton::Middle, Hit::Tab(i) | Hit::CloseTab(i)) | (MouseButton::Left, Hit::CloseTab(i)) => {
                self.close_tab(i, event_loop);
            }
            (MouseButton::Middle, Hit::Page) => {
                if let Some((node, url)) = self.link.clone() {
                    self.click_link(node, url, true);
                }
            }
            (MouseButton::Left, Hit::Page) => {
                self.address.focused = false;
                if let Some(f) = &mut self.find {
                    f.field.focused = false;
                }
                match self.control.filter(|_| self.link.is_none()) {
                    Some((node, control)) => {
                        self.tab().selection = None;
                        self.operate(node, control);
                    }
                    None => {
                        self.focus_field(None);
                        // Links are followed when the button is released.
                        self.start_selecting();
                    }
                }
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
            (MouseButton::Left, Hit::CloseNotice) => self.notice = None,
            (MouseButton::Left, Hit::Notice) => {
                if let Some(Notice::Download(_)) = self.notice.take() {
                    self.open_tab(internal::downloads_url().into(), true);
                }
            }
            (MouseButton::Left, Hit::Tab(i)) => self.activate(i),
            (MouseButton::Left, Hit::NewTab) => self.open_tab(internal::start_url().into(), true),
            (MouseButton::Left, Hit::Back) => self.go(-1),
            (MouseButton::Left, Hit::Forward) => self.go(1),
            (MouseButton::Left, Hit::Reload) => self.reload_or_stop(),
            (MouseButton::Left, Hit::Address) => {
                if self.address.focused {
                    self.address.all_selected = false;
                } else {
                    self.address.focus();
                }
            }
            (MouseButton::Left, Hit::ScrollBar) => self.dragging = true,
            _ => {}
        }
        self.redraw();
    }

    // ---- Forms ----

    fn focus_field(&mut self, node: Option<NodeId>) {
        let t = self.tab();
        let Some(page) = t.page.clone() else { return };
        if node == t.state.focus {
            return;
        }
        t.field = node.and_then(|n| {
            let (_, Control::Text { multiline }) = state::control_at(&page.doc, n)? else { return None };
            let mut text = TextField { multiline, ..Default::default() };
            text.insert(&t.state.value(&page.doc, n));
            Some(Field { node: n, multiline, text })
        });
        let state = Arc::make_mut(&mut t.state);
        state.focus = node;
        state.caret = t.field.as_ref().map_or(0, |f| f.text.cursor);
        self.redraw();
    }

    fn operate(&mut self, node: NodeId, control: Control) {
        match control {
            Control::Text { .. } => self.focus_field(Some(node)),
            Control::Submit => self.submit(node),
            c => {
                self.focus_field(if c == Control::Select { Some(node) } else { None });
                let t = self.tab();
                if let Some(p) = &t.page {
                    Arc::make_mut(&mut t.state).toggle(&p.doc, node, c);
                }
                self.redraw();
            }
        }
    }

    fn submit(&mut self, node: NodeId) {
        let t = self.tab();
        if let Some(to) = t.page.as_ref().and_then(|p| p.submit(&t.state, node)) {
            self.follow(to, false);
        }
    }

    /// Keys for the focused form field. Returns whether the key was used.
    fn field_key(&mut self, e: &KeyEvent) -> bool {
        let shift = self.modifiers.shift_key();
        let t = self.tab();
        let Some(page) = t.page.clone() else { return false };
        if e.logical_key == Key::Named(NamedKey::Tab) {
            let next = state::next_field(&page.doc, t.state.focus, shift);
            self.focus_field(next);
            return true;
        }
        let Some(focus) = t.state.focus else { return false };
        let Some(f) = &mut t.field else {
            // A focused <select>.
            let step = match &e.logical_key {
                Key::Named(NamedKey::ArrowDown) => 1,
                Key::Named(NamedKey::ArrowUp) => -1,
                _ => return false,
            };
            Arc::make_mut(&mut t.state).select_next(&page.doc, focus, step);
            self.redraw();
            return true;
        };
        match &e.logical_key {
            Key::Named(NamedKey::Enter) if !f.multiline => {
                self.submit(focus);
                return true;
            }
            Key::Named(NamedKey::Enter) => f.text.insert("\n"),
            Key::Named(NamedKey::Escape) => {
                self.focus_field(None);
                return true;
            }
            Key::Named(NamedKey::Backspace) => f.text.delete(false),
            Key::Named(NamedKey::Delete) => f.text.delete(true),
            Key::Named(NamedKey::ArrowLeft) => f.text.step(false),
            Key::Named(NamedKey::ArrowRight) => f.text.step(true),
            Key::Named(NamedKey::Home) => (f.text.cursor, f.text.all_selected) = (0, false),
            Key::Named(NamedKey::End) => (f.text.cursor, f.text.all_selected) = (f.text.text.len(), false),
            _ => match &e.text {
                Some(text) => f.text.insert(text),
                None => return false,
            },
        }
        self.field_changed();
        true
    }

    /// Copies the edited text into the page.
    fn field_changed(&mut self) {
        let t = self.tab();
        if let Some(f) = &t.field {
            let state = Arc::make_mut(&mut t.state);
            state.set(f.node, "value", Some(f.text.text.clone()));
            state.caret = f.text.cursor;
        }
        self.redraw();
    }

    fn reload_or_stop(&mut self) {
        let t = self.tab();
        if t.loading.take().is_some() {
            return;
        }
        t.history[t.position].scroll = t.scroll;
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
        self.redraw();
    }

    /// The focused text field of the browser itself.
    fn bar(&mut self) -> Option<&mut TextField> {
        if self.address.focused {
            return Some(&mut self.address);
        }
        self.find.as_mut().map(|f| &mut f.field).filter(|f| f.focused)
    }

    fn bar_is_idle(&self) -> bool {
        !self.address.focused && !self.find.as_ref().is_some_and(|f| f.field.focused)
    }

    fn find_edited(&mut self) {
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
                    None => return false,
                },
                "f" => self.open_find(),
                "d" => self.toggle_bookmark(),
                "j" => self.open_tab(internal::downloads_url().into(), true),
                "t" => self.open_tab(internal::start_url().into(), true),
                "w" => self.close_tab(self.active, event_loop),
                "l" => {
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
                "v" if self.bar().is_some() => {
                    let text = self.clipboard().and_then(|c| c.get_text().ok()).unwrap_or_default();
                    if let Some(f) = self.bar() {
                        f.insert(&text);
                    }
                    self.find_edited();
                }
                "v" if self.tab().field.is_some() => {
                    let text = self.clipboard().and_then(|c| c.get_text().ok());
                    if let (Some(text), Some(f)) = (text, &mut self.tab().field) {
                        f.text.insert(&text);
                    }
                    self.field_changed();
                }
                "c" | "x" => {
                    let cut = c.eq_ignore_ascii_case("x");
                    let t = &self.tabs[self.active];
                    let secret = self.bar_is_idle()
                        && t.page.as_ref().zip(t.field.as_ref()).is_some_and(|(p, f)| {
                            p.doc.attr(f.node, "type").is_some_and(|t| t.eq_ignore_ascii_case("password"))
                        });
                    let edited = match self.bar() {
                        Some(f) => Some(f),
                        None => self.tab().field.as_mut().map(|f| &mut f.text),
                    };
                    let text = match edited {
                        // Passwords stay in their field.
                        Some(_) if secret => None,
                        Some(f) if f.all_selected => {
                            let text = f.text.clone();
                            if cut {
                                f.delete(true);
                            }
                            Some(text)
                        }
                        Some(_) => None,
                        None => self.selected_text(),
                    };
                    if cut {
                        self.find_edited();
                        self.field_changed();
                    }
                    if let (Some(text), Some(b)) = (text, self.clipboard()) {
                        let _ = b.set_text(text);
                    }
                }
                "a" => {
                    if let Some(f) = self.bar() {
                        f.focus();
                    } else if let Some(f) = &mut self.tab().field {
                        f.text.focus();
                    } else if let Some((text, _)) = self.text() {
                        self.tab().selection = text.all();
                    }
                }
                d => match d.parse::<usize>() {
                    Ok(9) => self.activate(count - 1),
                    Ok(n) if n <= count => self.activate(n - 1),
                    _ => return false,
                },
            },
            _ => return false,
        }
        true
    }

    fn key(&mut self, e: &KeyEvent, event_loop: &ActiveEventLoop) {
        // AltGr reports Ctrl+Alt on Windows and must keep typing characters.
        if self.command() && !self.modifiers.alt_key() {
            if self.shortcut(&e.logical_key, event_loop) {
                self.redraw();
            }
            return;
        }
        if let Key::Named(k) = &e.logical_key {
            match k {
                NamedKey::F3 if self.find.is_some() => {
                    return self.find_step(if self.modifiers.shift_key() { -1 } else { 1 });
                }
                NamedKey::F3 => return self.open_find(),
                NamedKey::Escape if !self.address.focused && self.find.is_some() => return self.close_find(),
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
        if let Some(a) = self.bar() {
            match &e.logical_key {
                Key::Named(NamedKey::Enter) if searching => return self.find_step(if shift { -1 } else { 1 }),
                Key::Named(NamedKey::Enter) => {
                    let url = internal::address_to_url(&a.text);
                    a.focused = false;
                    return self.navigate(url.into());
                }
                Key::Named(NamedKey::Escape) => {
                    self.show_address();
                    self.address.focused = false;
                }
                Key::Named(NamedKey::ArrowLeft) => a.step(false),
                Key::Named(NamedKey::ArrowRight) => a.step(true),
                Key::Named(NamedKey::Home) => (a.cursor, a.all_selected) = (0, false),
                Key::Named(NamedKey::End) => (a.cursor, a.all_selected) = (a.text.len(), false),
                k => {
                    match k {
                        Key::Named(NamedKey::Backspace) => a.delete(false),
                        Key::Named(NamedKey::Delete) => a.delete(true),
                        _ => a.insert(e.text.as_deref().unwrap_or_default()),
                    }
                    self.find_edited();
                }
            }
            self.redraw();
            return;
        }
        if self.field_key(e) {
            return;
        }
        let page = self.viewport().height * 0.9;
        match &e.logical_key {
            Key::Named(NamedKey::ArrowDown) => self.scroll_by(60.0),
            Key::Named(NamedKey::ArrowUp) => self.scroll_by(-60.0),
            Key::Named(NamedKey::PageDown) => self.scroll_by(page),
            Key::Named(NamedKey::PageUp) => self.scroll_by(-page),
            Key::Named(NamedKey::Space) => self.scroll_by(if self.modifiers.shift_key() { -page } else { page }),
            Key::Named(NamedKey::Home) => self.scroll_to(0.0),
            Key::Named(NamedKey::End) => self.scroll_to(f32::MAX),
            _ => {}
        }
    }

    /// Keeps the download progress moving and removes old messages.
    fn watch_notice(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if self.notice_until.is_some_and(|t| t <= now) {
            (self.notice, self.notice_until, self.resend) = (None, None, None);
            self.redraw();
        }
        if let Some(Notice::Download(d)) = &self.notice
            && self.notice_until.is_none()
        {
            let ended = d.result().is_some();
            self.redraw();
            if !ended {
                return Some(now + Duration::from_millis(250));
            }
            self.notice_until = Some(now + Duration::from_secs(8));
        }
        self.notice_until
    }

    /// Frees the layouts of tabs nobody looks at. Returns when to check again.
    fn hibernate(&mut self) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if i == self.active || t.view.is_none() {
                continue;
            }
            let due = t.hidden_since + HIBERNATE_AFTER;
            if due <= Instant::now() {
                t.view = None;
            } else {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        next
    }
}

fn url_has_fragment(u: &Url) -> bool {
    u.fragment().is_some()
}

/// Loads the page's images, reporting at most ten times a second.
fn load_resources(engine: &Engine, page: &Page, viewport: Viewport, state: &State, proxy: &EventLoopProxy<Event>) {
    let last = Mutex::new((Instant::now(), proxy.clone()));
    let new = page.load_resources(engine, viewport, state, || {
        if let Ok(mut s) = last.lock()
            && s.0.elapsed() > Duration::from_millis(100)
        {
            s.0 = Instant::now();
            let _ = s.1.send_event(Event::Changed);
        }
    });
    if new {
        let _ = proxy.send_event(Event::Changed);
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
                self.show_address();
                self.redraw();
            }
            Err(e) => {
                self.failure = Some(format!("az ablak nem hozható létre: {e}"));
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
        self.profile.save(&self.engine);
        match event {
            Event::Downloading { tab, load, file } => self.downloading(tab, load, file, event_loop),
            Event::Loaded { tab, load, page, view } => self.loaded(tab, load, page, view),
            Event::Changed => self.redraw(),
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, _: StartCause) {
        if self.exit_at.is_some_and(|t| t <= Instant::now()) {
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.images_due.is_some_and(|t| t <= Instant::now()) {
            self.images_due = None;
            if let Some(page) = self.tab().page.clone() {
                let (engine, proxy, viewport) = (self.engine.clone(), self.proxy.clone(), self.viewport());
                let state = self.tab().state.clone();
                std::thread::spawn(move || load_resources(&engine, &page, viewport, &state, &proxy));
            }
        }
        let next = [self.hibernate(), self.refresh(), self.watch_notice(), self.images_due, self.exit_at]
            .into_iter()
            .flatten()
            .min();
        event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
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
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                self.key(&event, event_loop);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let old = std::mem::replace(&mut self.mouse, position);
                if self.dragging
                    && let Some(c) = self.chrome()
                {
                    let dy = c.drag_to_scroll((position.y - old.y) as f32, self.scroll_state());
                    self.scroll_by(dy);
                } else {
                    self.update_hover();
                    self.drag();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.mouse = PhysicalPosition::new(-1.0, -1.0);
                self.update_hover();
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => self.press(button, event_loop),
            WindowEvent::MouseInput { state: ElementState::Released, button: MouseButton::Left, .. } => {
                self.release();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let k = self.page_scale();
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 90.0 / self.zoom,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / k,
                };
                if self.command() {
                    self.set_zoom(self.zoom * if dy > 0.0 { 1.1 } else { 1.0 / 1.1 });
                } else if !self.scroll_inner(-dy) {
                    self.scroll_by(-dy);
                }
            }
            _ => {}
        }
    }
}
