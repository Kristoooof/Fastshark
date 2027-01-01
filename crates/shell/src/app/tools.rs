//! The inspector: a page of our own (`fastshark://tools`) below the page that
//! it is about. Both are ordinary pages, each in its process; what one end
//! asks and the other one answers goes through here. The answers come from the
//! page that is looked at, so the inspector only believes that they are text.

use super::{App, Event};
use crate::frames::SMALL;
use crate::internal;
use crate::menu;
use crate::os;
use crate::proto::{Look, Open, TabEvent, TabInput, ToBrowser, ToSite};
use crate::sites::{self, Screen, Site};
use crate::tab::Arrived;
use fastshark_engine::css::color::Color;
use fastshark_engine::paint::{Canvas, Rect};
use fastshark_engine::script::MouseKind;
use fastshark_engine::{Url, Viewport};
use std::sync::Arc;
use winit::event::MouseScrollDelta;

/// What its tab is called; no other one has this number.
pub const TAB: u64 = SMALL - 1;
/// So much of the page stays, in the pixels of the system.
const LEAST: f32 = 90.0;

pub struct Tools {
    /// The tab that it is about.
    pub of: u64,
    site: Option<Arc<Site>>,
    /// The number of its document, and whether that is there.
    doc: u64,
    ready: bool,
    /// Its script has begun to listen.
    listens: bool,
    screen: Screen,
    pub look: Look,
    pub height: f32,
    /// The keyboard belongs to it.
    pub focused: bool,
    /// The left button went down here, or on the edge.
    pub pressed: bool,
    pub dragging: bool,
    /// What to say as soon as it is there.
    waiting: Vec<String>,
    told: Option<(Viewport, f32)>,
    told_state: Option<(bool, bool)>,
    /// It looks different.
    pub is_new: bool,
}

/// Text as it is written in JSON.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out += "\\n",
            c if c < ' ' => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl App {
    /// Opens it for the tab that is shown, or does something in it: `pick` an
    /// element, show the one that was `clicked`, or the `console`.
    pub(super) fn open_tools(&mut self, what: &str) {
        let (id, scripted) = (self.tab().id, self.tab().scripted);
        let what = format!("{{\"on\":\"open\",\"what\":{}}}", quoted(what));
        let height = self.tools.as_ref().map_or(300.0, |t| t.height);
        if self.tools.as_ref().is_some_and(|t| t.of == id) {
            if let Some(t) = &mut self.tools {
                t.focused = true;
            }
            self.address.focused = false;
            return self.tell_tools(what);
        }
        self.close_tools();
        let doc = self.next();
        self.tools = Some(Tools {
            of: id,
            site: None,
            doc,
            ready: false,
            listens: false,
            screen: Screen::default(),
            look: Look::default(),
            height,
            focused: true,
            pressed: false,
            dragging: false,
            waiting: vec![what],
            told: None,
            told_state: None,
            is_new: true,
        });
        self.address.focused = false;
        let (sites, profile, proxy) = (self.sites.clone(), self.profile.clone(), self.proxy.clone());
        let work = move || {
            let Ok(url) = Url::parse("fastshark://tools") else { return };
            let Ok(document) = internal::fetch(&sites, &profile, &url.clone().into(), TAB, None) else { return };
            let site = sites.get(&url, TAB);
            let _ = proxy.send_event(Event::Arrived { tab: TAB, load: doc, document, site });
        };
        sites::with_stack("tools", work);
        // Pages without scripts have nobody who could answer.
        if !scripted && self.tab().document != 0 && self.tab().loading.is_none() {
            self.revisit();
        }
        self.redraw();
    }

    pub(super) fn toggle_tools(&mut self) {
        if self.shows_tools() { self.close_tools() } else { self.open_tools("") }
    }

    pub(super) fn close_tools(&mut self) {
        let Some(t) = self.tools.take() else { return };
        if let Some(s) = &t.site {
            s.send(ToSite::Close { tab: TAB });
        }
        self.sites.forget_tab(TAB);
        if let Some(t) = self.tabs.iter().find(|tab| tab.id == t.of) {
            t.tell(TabInput::Tools(String::new()));
        }
        self.redraw();
    }

    /// Its document is ready to be opened.
    pub(super) fn tools_arrived(&mut self, load: u64, document: Arrived, site: Result<Arc<Site>, String>) {
        let scale = self.chrome().map_or(1.0, |c| c.scale);
        let Some(t) = self.tools.as_mut().filter(|t| t.doc == load) else { return };
        let Ok(site) = site else {
            self.tools = None;
            return self.redraw();
        };
        t.site = Some(site.clone());
        let open = Open {
            tab: TAB,
            doc: load,
            url: document.url,
            posted: false,
            status: document.status,
            content_type: document.content_type,
            body: document.body,
            rules: document.rules,
            viewport: Viewport { width: 1000.0, height: t.height },
            scale,
            visible: true,
            scroll: 0.0,
            referrer: None,
            history: 1.into(),
            scripts: true,
            tools: false,
            kept: Default::default(),
            around: None,
            opener: None,
        };
        self.sites.open(&site, open);
        self.redraw();
    }

    /// A process says something about it.
    pub(super) fn tools_message(&mut self, site: u64, m: ToBrowser) {
        let Some(t) = self.tools.as_mut().filter(|t| t.site.as_ref().is_some_and(|s| s.id == site)) else { return };
        match m {
            ToBrowser::Frame { tab, doc, buffer, half, .. } if doc == t.doc => {
                if t.screen.frame(site, tab, doc, buffer, half) {
                    t.is_new = true;
                    self.request_redraw();
                }
            }
            ToBrowser::Look { doc, look, .. } if doc == t.doc => {
                t.look = look;
                self.update_hover();
            }
            ToBrowser::Event { doc, event, .. } if doc == t.doc => match event {
                TabEvent::Opened { .. } => {
                    t.ready = true;
                    self.redraw();
                }
                TabEvent::Tools(text) if text == "!close" => self.close_tools(),
                TabEvent::Tools(text) if text == "!ready" => {
                    t.listens = true;
                    for text in std::mem::take(&mut t.waiting) {
                        self.tell_tools(text);
                    }
                }
                TabEvent::Tools(text) => {
                    let of = t.of;
                    if let Some(tab) = self.tabs.iter().find(|t| t.id == of) {
                        tab.tell(TabInput::Tools(text));
                    }
                }
                TabEvent::Copy(clip) => {
                    if let (Some(text), Some(b)) = (clip.text, self.clipboard()) {
                        let _ = b.set_text(text);
                    }
                }
                TabEvent::Menu(under) => {
                    self.show_menu(menu::for_field(under.selected, under.editable));
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Tells the inspector something.
    pub(super) fn tell_tools(&mut self, text: String) {
        let Some(t) = &mut self.tools else { return };
        match &t.site {
            Some(s) if t.listens => s.tab(TAB, TabInput::Tools(text)),
            // A page that writes without an end must not fill the memory.
            _ if t.waiting.len() < 500 => t.waiting.push(text),
            _ => {}
        }
    }

    /// The same if it is about this tab.
    pub(super) fn tell_tools_of(&mut self, tab: u64, text: impl FnOnce() -> String) {
        if self.tools.as_ref().is_some_and(|t| t.of == tab) {
            self.tell_tools(text());
        }
    }

    pub(super) fn tools_logged(&mut self, tab: u64, level: &str, text: &str) {
        let line = || format!("{{\"on\":\"log\",\"level\":{},\"text\":{}}}", quoted(level), quoted(text));
        self.tell_tools_of(tab, line);
    }

    /// It is open and can be seen.
    pub(super) fn shows_tools(&self) -> bool {
        let id = self.tabs.get(self.active).map(|t| t.id);
        self.full.is_none() && self.tools.as_ref().is_some_and(|t| Some(t.of) == id)
    }

    pub(super) fn uses_tools(&self) -> bool {
        self.shows_tools() && !self.address.focused && self.tools.as_ref().is_some_and(|t| t.focused)
    }

    /// How much it takes from a window of this height, in device pixels.
    pub(super) fn tools_height(&self, height: f32, scale: f32, top: f32) -> i32 {
        let Some(t) = self.tools.as_ref().filter(|_| self.shows_tools()) else { return 0 };
        let most = height - (top + LEAST) * scale;
        (t.height * scale).min(most).max(0.0).round() as i32
    }

    pub(super) fn tools_input(&mut self, i: TabInput) {
        if let Some(s) = self.tools.as_ref().filter(|t| t.ready).and_then(|t| t.site.as_ref()) {
            s.tab(TAB, i);
        }
    }

    /// What the keyboard does goes to where the user has clicked last.
    pub(super) fn typed(&mut self, i: TabInput) {
        if self.uses_tools() { self.tools_input(i) } else { self.page_input(i) }
    }

    fn tools_point(&self) -> (f32, f32) {
        let Some(c) = self.chrome() else { return (-1.0, -1.0) };
        let top = c.tools_area().y0 as f32;
        (self.mouse.x as f32 / c.scale, (self.mouse.y as f32 - top) / c.scale)
    }

    pub(super) fn tools_mouse(&mut self, kind: MouseKind, button: u8) {
        let ((x, y), modifiers) = (self.tools_point(), self.modifiers());
        self.tools_input(TabInput::Mouse { n: 0, kind, x, y, button, modifiers });
    }

    pub(super) fn tools_wheel(&mut self, delta: MouseScrollDelta) {
        let k = self.chrome().map_or(1.0, |c| c.scale);
        let (dx, dy, whole) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (x * 100.0, y * 100.0, x.fract() == 0.0 && y.fract() == 0.0),
            MouseScrollDelta::PixelDelta(p) => (p.x as f32 / k, p.y as f32 / k, false),
        };
        let ((x, y), modifiers) = (self.tools_point(), self.modifiers());
        let smooth = whole && os::animates();
        self.tools_input(TabInput::Wheel { n: 0, x, y, dx: -dx, dy: -dy, smooth, modifiers });
    }

    /// The edge follows the mouse.
    pub(super) fn drag_tools(&mut self) {
        let Some(c) = self.chrome() else { return };
        let most = c.height as f32 / c.scale - crate::chrome::HEIGHT - LEAST;
        let y = self.mouse.y as f32;
        if let Some(t) = &mut self.tools {
            t.height = ((c.height as f32 - y) / c.scale).min(most).max(80.0);
        }
        self.redraw();
    }

    /// Gives its process something to draw on, and tells it what it has to
    /// know.
    pub(super) fn fit_tools(&mut self) {
        let (shown, used) = (self.shows_tools(), self.has_keyboard && self.uses_tools());
        let Some(c) = self.chrome() else { return };
        let a = c.tools_area();
        let Some(t) = self.tools.as_mut().filter(|t| t.ready) else { return };
        let Some(site) = t.site.clone() else { return };
        if t.told_state != Some((shown, used)) {
            t.told_state = Some((shown, used));
            site.tab(TAB, TabInput::Visible(shown));
            site.tab(TAB, TabInput::Focused(used, used, false));
        }
        if !shown || a.is_empty() {
            return;
        }
        let (w, h) = (a.x1 - a.x0, a.y1 - a.y0);
        t.screen.give_to(TAB, Some(&site), w as u32, h as u32);
        let viewport = Viewport { width: w as f32 / c.scale, height: h as f32 / c.scale };
        if t.told != Some((viewport, c.scale)) {
            t.told = Some((viewport, c.scale));
            site.tab(TAB, TabInput::Viewport(viewport, c.scale));
        }
    }

    /// A page is in this tab now; the inspector starts again with it.
    pub(super) fn tools_follow(&mut self, tab: u64) {
        self.tell_tools_of(tab, || "{\"on\":\"page\"}".into());
    }

    /// After a process has ended.
    pub(super) fn tools_gone(&mut self, site: u64) {
        if self.tools.as_ref().is_some_and(|t| t.site.as_ref().is_some_and(|s| s.id == site)) {
            self.close_tools();
        }
    }
}

impl Tools {
    /// Draws the part of it that lies in `part`.
    pub fn draw(&self, canvas: &mut Canvas, area: Rect, part: Rect, width: usize, line: Color) {
        let part = part.intersect(area);
        if part.is_empty() {
            return;
        }
        match self.screen.of(TAB, self.doc) {
            Some((p, half)) => p.copy_part(half, canvas.pixels, width, area, part),
            None => canvas.fill(part, line),
        }
        canvas.fill(Rect { y1: area.y0 + 1, ..area }, line);
    }
}

/// What the page `fastshark://tools` is made of.
pub fn document() -> String {
    include_str!("../tools.html").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastshark_engine::page;

    #[test]
    fn text_in_messages() {
        assert_eq!(quoted("a\"\\\n\u{1}ű"), "\"a\\\"\\\\\\n\\u0001ű\"");
        let page = page::from_html(
            &fastshark_engine::Engine::new(0),
            &Url::parse("fastshark://tools").expect("url"),
            &document(),
        );
        assert!(fastshark_engine::script::is_needed(&page));
    }
}
