//! The browser's own controls: tab strip, toolbar, scroll bar, link preview.
//! Drawn with the engine's canvas, so there is no separate UI toolkit.

use crate::menu::Menu;
use fastshark_engine::css::color::Color;
use fastshark_engine::paint::{Canvas, Rect};
use fastshark_engine::session::TextField;
use fastshark_engine::style::ComputedStyle;
use fastshark_engine::text::{FontContext, TextBackend};
use std::sync::Arc;

/// Heights in logical pixels.
const STRIP: f32 = 38.0;
const TOOLBAR: f32 = 42.0;
pub const HEIGHT: f32 = STRIP + TOOLBAR;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Tab(usize),
    CloseTab(usize),
    NewTab,
    Back,
    Forward,
    Reload,
    Address,
    /// Whether others can read what goes to the site.
    Seal,
    Bookmark,
    FindField,
    FindPrevious,
    FindNext,
    FindClose,
    Notice,
    CloseNotice,
    /// The answers to a question of the page.
    Accept,
    Cancel,
    /// Load the page again after it crashed.
    Again,
    /// The arrow that brings a frozen page back.
    Thaw,
    /// The rest of a frozen page.
    Frozen,
    /// The rest of the question; nothing below it can be used.
    Dialog,
    /// One of the lines below a dialog.
    Choice(usize),
    ScrollBar,
    Page,
    /// The inspector, and its upper edge, which can be moved.
    Tools,
    ToolsEdge,
    /// A page below the address that the user may mean.
    Suggestion(usize),
    /// The open menu has the mouse, wherever that is.
    Menu(Option<usize>),
    Nothing,
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    strip: Color,
    bar: Color,
    field: Color,
    text: Color,
    faint: Color,
    accent: Color,
    pub line: Color,
}

pub const LIGHT: Theme = Theme {
    strip: Color(0xFFDC_E4E8),
    bar: Color(0xFFF9_FBFC),
    field: Color(0xFFE9_EFF2),
    text: Color(0xFF1D_2B33),
    faint: Color(0xFF6A_7B84),
    accent: Color(0xFF00_7FA8),
    line: Color(0xFFCF_D9DE),
};

pub const DARK: Theme = Theme {
    strip: Color(0xFF12_191D),
    bar: Color(0xFF1F_292F),
    field: Color(0xFF12_191D),
    text: Color(0xFFE6_EDF0),
    faint: Color(0xFF8F_A1AA),
    accent: Color(0xFF3F_B8DE),
    line: Color(0xFF33_4149),
};

/// What the controls show right now.
pub struct State<'a> {
    pub tabs: &'a [(String, bool)],
    pub active: usize,
    pub address: &'a TextField,
    pub can_back: bool,
    pub can_forward: bool,
    pub loading: bool,
    pub hover: Hit,
    /// `(scroll, page height)` in CSS pixels and the visible height.
    pub scroll: (f32, f32, f32),
    /// How far the page has moved sideways, and how far it can.
    pub across: (f32, f32),
    pub link: Option<&'a str>,
    pub bookmarked: bool,
    /// Whether the page came safely. Nothing for our own ones.
    pub sealed: Option<bool>,
    pub find: Option<Find<'a>>,
    pub notice: Option<Notice<'a>>,
    pub dialog: Option<Dialog<'a>>,
    /// Instead of the page: what went wrong with it.
    pub trouble: Option<Trouble<'a>>,
    /// There is only a picture of the page.
    pub frozen: bool,
    /// Below a tab: its number, title and use of memory.
    pub tip: Option<(usize, &'a str, &'a str)>,
    pub menu: Option<&'a Menu>,
    /// Titles and addresses that the user may mean, and the one that is
    /// chosen.
    pub suggested: (&'a [(String, String)], Option<usize>),
}

#[derive(Clone, Copy, Debug)]
pub struct Trouble<'a> {
    /// Below the button, for whoever wants to report it.
    pub why: &'a [String],
    pub title: &'a str,
    pub text: &'a [&'a str],
}

/// A question or message of the page.
#[derive(Clone, Copy, Debug)]
pub struct Dialog<'a> {
    pub title: &'a str,
    pub text: &'a str,
    pub field: Option<&'a TextField>,
    /// Next to it, and only dots are shown.
    pub password: Option<&'a TextField>,
    /// The one that is suggested, and the other one.
    pub buttons: (&'a str, Option<&'a str>),
    /// What there is to pick from, and what is picked.
    pub choices: (&'a [String], usize),
}

/// The bar for searching in the page.
#[derive(Clone, Copy, Debug)]
pub struct Find<'a> {
    pub field: &'a TextField,
    /// Number of the current match, from 0, and how many there are.
    pub current: usize,
    pub count: usize,
}

/// A message in the lower right corner.
#[derive(Clone, Copy, Debug)]
pub struct Notice<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    /// From 0 to 1.
    pub progress: Option<f32>,
}

/// What lies over the page and takes clicks from it.
#[derive(Clone, Copy, Default)]
pub struct Overlays {
    pub find: bool,
    pub notice: bool,
    /// Lines below the address.
    pub suggested: usize,
    /// The address has a mark in front of it.
    pub seal: bool,
    /// Whether there is a dialog, with a cancel button.
    pub dialog: Option<bool>,
    /// Lines below it, of which the user picks one.
    pub choices: usize,
    /// There is a message instead of the page.
    pub trouble: bool,
    /// There is a picture instead of the page.
    pub frozen: bool,
}

/// Geometry in device pixels.
pub struct Chrome {
    pub width: i32,
    pub height: i32,
    pub scale: f32,
    /// Only the page is there.
    pub full: bool,
    /// Height of the inspector below the page.
    pub below: i32,
}

/// What a picture of the window shows, to find out what is new in the next
/// one. The numbers stand for everything that they were made of.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Looks {
    pub size: (i32, i32, i32, i32),
    /// Tab and document.
    pub page: (u64, u64),
    /// Tabs, buttons and the address.
    pub bars: u64,
    /// The scroll bar, and how wide its place is.
    pub thumb: u64,
    pub width: i32,
    /// What lies over the page, or 0.
    pub above: u64,
}

fn number_of(v: &impl std::fmt::Debug) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    format!("{v:?}").hash(&mut h);
    h.finish().max(1)
}

impl Chrome {
    pub fn looks(&self, s: &State, dark: bool, page: (u64, u64)) -> Looks {
        let thumb = self.thumb(s.scroll);
        let nothing = s.link.is_none()
            && s.find.is_none()
            && s.notice.is_none()
            && s.dialog.is_none()
            && s.trouble.is_none()
            && s.tip.is_none()
            && s.menu.is_none()
            && s.suggested.0.is_empty()
            && !s.frozen;
        let menu = s.menu.map(|m| (m.at, m.lines.len()));
        let above = (s.link, s.find, s.notice, s.dialog, s.trouble, s.tip, s.frozen, dark, menu, s.suggested);
        let marks = (s.bookmarked, s.sealed);
        let bars = (s.tabs, s.active, s.address, s.can_back, s.can_forward, s.loading, marks, s.hover, dark, self.full);
        Looks {
            size: (self.width, self.height, self.page_area().y0, self.below),
            page,
            bars: number_of(&bars),
            thumb: number_of(&(thumb, s.hover == Hit::ScrollBar, self.across(s.across))),
            width: self.bar_width(s.scroll),
            // What is under the mouse only matters where there is something.
            above: if nothing { 0 } else { number_of(&(above, s.hover)) },
        }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    pub fn page_area(&self) -> Rect {
        let top = if self.full { 0 } else { self.px(HEIGHT) };
        let bottom = self.height - self.below;
        Rect { x0: 0, y0: top.min(bottom), x1: self.width, y1: bottom }
    }

    /// Where the inspector is.
    pub fn tools_area(&self) -> Rect {
        Rect { x0: 0, y0: self.height - self.below, x1: self.width, y1: self.height }
    }

    fn tab(&self, i: usize, count: usize) -> Rect {
        let room = (self.width - self.px(52.0)).max(1) as f32 / count.max(1) as f32;
        let w = room.min(230.0 * self.scale);
        let left = self.px(8.0) as f32;
        Rect {
            x0: (left + w * i as f32) as i32,
            y0: self.px(6.0),
            x1: (left + w * (i + 1) as f32) as i32,
            y1: self.px(STRIP),
        }
    }

    /// The place among the tabs for one that is dragged to here.
    pub fn place_of_tab(&self, x: i32, count: usize) -> usize {
        let first = self.tab(0, count);
        ((x - first.x0).max(0) / (first.x1 - first.x0).max(1)).min(count as i32 - 1) as usize
    }

    fn close(&self, tab: Rect) -> Option<Rect> {
        // Narrow tabs have no room for it.
        (tab.x1 - tab.x0 > self.px(70.0))
            .then(|| Rect::new(tab.x1 - self.px(27.0), tab.y0 + self.px(6.0), self.px(20.0), self.px(20.0)))
    }

    fn new_tab(&self, count: usize) -> Rect {
        let last = self.tab(count.max(1) - 1, count);
        Rect::new(last.x1 + self.px(5.0), self.px(9.0), self.px(26.0), self.px(26.0))
    }

    fn button(&self, i: usize) -> Rect {
        Rect::new(self.px(8.0 + 34.0 * i as f32), self.px(STRIP + 5.0), self.px(32.0), self.px(32.0))
    }

    fn field(&self) -> Rect {
        Rect {
            x0: self.px(116.0),
            y0: self.px(STRIP + 5.0),
            x1: (self.width - self.px(10.0)).max(self.px(116.0)),
            y1: self.px(HEIGHT - 5.0),
        }
    }

    /// A line below the address field.
    fn suggestion(&self, i: usize) -> Rect {
        let (f, h) = (self.field(), self.px(34.0));
        let y = f.y1 + self.px(9.0) + h * i as i32;
        Rect { y0: y, y1: y + h, ..f }
    }

    /// The bookmark button inside the address field.
    fn bookmark(&self) -> Rect {
        let f = self.field();
        Rect { x0: f.x1 - self.px(32.0), ..f }
    }

    fn find_bar(&self) -> Rect {
        let w = self.px(360.0).min(self.width);
        Rect::new((self.width - w - self.px(16.0)).max(0), self.page_area().y0, w, self.px(44.0))
    }

    /// Previous, next and close.
    fn find_button(&self, i: i32) -> Rect {
        let b = self.find_bar();
        Rect::new(b.x1 - self.px(6.0) - self.px(30.0) * (3 - i), b.y0 + self.px(7.0), self.px(30.0), self.px(30.0))
    }

    fn notice(&self) -> Rect {
        let w = self.px(340.0).min(self.width);
        let (x, y) = (self.width - w - self.px(16.0), self.height - self.px(74.0));
        Rect::new(x.max(0), y.max(self.page_area().y0), w, self.px(58.0))
    }

    fn dialog(&self) -> Rect {
        let w = self.px(460.0).min(self.width);
        let a = self.page_area();
        Rect::new((self.width - w) / 2, a.y0 + self.px(24.0), w, self.px(200.0))
    }

    fn choice(&self, i: usize) -> Rect {
        let d = self.dialog();
        Rect::new(d.x0, d.y1 + self.px(8.0) + self.px(32.0) * i as i32, d.x1 - d.x0, self.px(32.0))
    }

    /// The message instead of a page.
    fn trouble(&self) -> Rect {
        let a = self.page_area();
        let w = self.px(460.0).min(self.width - self.px(32.0)).max(0);
        Rect::new(
            (self.width - w) / 2,
            a.y0 + ((a.y1 - a.y0 - self.px(200.0)) / 3).max(self.px(16.0)),
            w,
            self.px(200.0),
        )
    }

    fn again(&self) -> Rect {
        let r = self.trouble();
        Rect::new(r.x0, r.y0 + self.px(116.0), self.px(120.0), self.px(34.0))
    }

    /// The arrow in the middle of a frozen page.
    fn thaw(&self) -> Rect {
        let (x, y) = center(self.page_area());
        let r = self.px(44.0);
        Rect::new(x as i32 - r, y as i32 - r, 2 * r, 2 * r)
    }

    /// Accept and cancel, from the right.
    fn dialog_button(&self, i: i32) -> Rect {
        let d = self.dialog();
        let w = self.px(96.0);
        Rect::new(d.x1 - self.px(16.0) - w * (i + 1) - self.px(8.0) * i, d.y1 - self.px(46.0), w, self.px(32.0))
    }

    fn close_notice(&self) -> Rect {
        let n = self.notice();
        Rect::new(n.x1 - self.px(32.0), n.y0 + self.px(6.0), self.px(26.0), self.px(26.0))
    }

    fn thumb(&self, scroll: (f32, f32, f32)) -> Option<Rect> {
        let (top, total, visible) = scroll;
        if total <= visible + 1.0 || self.full {
            return None;
        }
        let a = self.page_area();
        let track = (a.y1 - a.y0) as f32;
        let h = (visible / total * track).max(self.px(32.0) as f32).min(track);
        let y = top / (total - visible) * (track - h);
        Some(Rect::new(a.x1 - self.px(10.0), a.y0 + y as i32, self.px(8.0), h as i32))
    }

    /// The bar at the lower edge of a page that is too wide. It only shows
    /// where one is.
    fn across(&self, (left, room): (f32, f32)) -> Option<Rect> {
        if room <= 0.0 || self.full {
            return None;
        }
        let a = self.page_area();
        let track = (a.x1 - a.x0 - self.px(12.0)).max(1) as f32;
        let visible = track / self.scale;
        let w = (visible / (visible + room) * track).max(self.px(32.0) as f32).min(track);
        let x = (left / room).min(1.0) * (track - w);
        Some(Rect::new(a.x0 + x as i32, a.y1 - self.px(10.0), w as i32, self.px(8.0)))
    }

    /// Room of the scroll bar at the right edge, if there is one.
    pub fn bar_width(&self, scroll: (f32, f32, f32)) -> i32 {
        self.thumb(scroll).map_or(0, |_| self.px(10.0))
    }

    /// Page scroll distance for a drag of the scroll bar by `dy` pixels.
    pub fn drag_to_scroll(&self, dy: f32, scroll: (f32, f32, f32)) -> f32 {
        let a = self.page_area();
        let Some(t) = self.thumb(scroll) else { return 0.0 };
        let free = (a.y1 - a.y0 - (t.y1 - t.y0)).max(1) as f32;
        dy / free * (scroll.1 - scroll.2)
    }

    pub fn hit(&self, x: i32, y: i32, tabs: usize, scroll: (f32, f32, f32), over: Overlays) -> Hit {
        if let Some(i) = (0..over.suggested).find(|i| self.suggestion(*i).contains(x, y)) {
            return Hit::Suggestion(i);
        }
        let tools = self.tools_area();
        if self.below > 0 && y >= tools.y0 && !(over.notice && self.notice().contains(x, y)) {
            return if y < tools.y0 + self.px(5.0) { Hit::ToolsEdge } else { Hit::Tools };
        }
        if let Some(can_cancel) = over.dialog.filter(|_| y >= self.page_area().y0) {
            return match () {
                () if self.dialog_button(0).contains(x, y) => Hit::Accept,
                () if can_cancel && self.dialog_button(1).contains(x, y) => Hit::Cancel,
                () => (0..over.choices).find(|i| self.choice(*i).contains(x, y)).map_or(Hit::Dialog, Hit::Choice),
            };
        }
        if over.find && self.find_bar().contains(x, y) {
            let buttons = [Hit::FindPrevious, Hit::FindNext, Hit::FindClose];
            let i = (0..3).find(|i| self.find_button(*i).contains(x, y));
            return i.map_or(Hit::FindField, |i| buttons[i as usize]);
        }
        if over.notice && self.notice().contains(x, y) {
            return if self.close_notice().contains(x, y) { Hit::CloseNotice } else { Hit::Notice };
        }
        if over.trouble && y >= self.page_area().y0 {
            return if self.again().contains(x, y) { Hit::Again } else { Hit::Nothing };
        }
        if over.frozen && y >= self.page_area().y0 {
            let ((mx, my), r) = (center(self.thaw()), 44.0 * self.scale);
            let inside = (x as f32 - mx).hypot(y as f32 - my) <= r;
            return if inside { Hit::Thaw } else { Hit::Frozen };
        }
        if y >= self.page_area().y0 {
            let on_bar = x >= self.width - self.px(14.0) && self.thumb(scroll).is_some();
            return if on_bar { Hit::ScrollBar } else { Hit::Page };
        }
        for i in 0..tabs {
            let t = self.tab(i, tabs);
            if t.contains(x, y) {
                return if self.close(t).is_some_and(|c| c.contains(x, y)) { Hit::CloseTab(i) } else { Hit::Tab(i) };
            }
        }
        let buttons = [Hit::Back, Hit::Forward, Hit::Reload];
        if let Some(i) = (0..3).find(|i| self.button(*i).contains(x, y)) {
            return buttons[i];
        }
        if self.new_tab(tabs).contains(x, y) {
            return Hit::NewTab;
        }
        if self.bookmark().contains(x, y) {
            return Hit::Bookmark;
        }
        if over.seal && self.seal().contains(x, y) {
            return Hit::Seal;
        }
        if self.field().contains(x, y) { Hit::Address } else { Hit::Nothing }
    }

    fn font(&self, bold: bool) -> Arc<ComputedStyle> {
        let mut s = ComputedStyle::initial().child();
        s.font_family = "system-ui".into();
        s.font_size = 13.0;
        s.font_weight = if bold { 600 } else { 400 };
        Arc::new(s)
    }

    /// Text in one line, cut off at the right edge. Returns its width.
    fn label(&self, c: &mut Canvas, fonts: &FontContext, text: &str, area: Rect, color: Color, bold: bool) -> i32 {
        let style = self.font(bold);
        // Long titles are cut before shaping them.
        let short: String = text.chars().take(400).collect();
        let shaped = fonts.shape(&short, &style);
        let m = fonts.metrics(&style);
        let old = c.push_clip(area);
        let middle = (area.y0 + area.y1) as f32 / 2.0;
        let base = middle + (m.ascent - m.descent) * self.scale / 2.0;
        c.text(fonts, &shaped, area.x0 as f32, base, self.scale, color);
        c.clip = old;
        (shaped.width * self.scale) as i32
    }

    /// Tabs, buttons and the address.
    fn paint_bars(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, s: &State) {
        let k = self.scale;
        c.fill(Rect::new(0, 0, self.width, self.px(STRIP)), t.strip);
        c.fill(Rect::new(0, self.px(STRIP), self.width, self.px(HEIGHT) - self.px(STRIP)), t.bar);
        c.fill(Rect::new(0, self.px(HEIGHT) - self.px(1.0).max(1), self.width, self.px(1.0).max(1)), t.line);

        for (i, (title, loading)) in s.tabs.iter().enumerate() {
            let r = self.tab(i, s.tabs.len());
            let active = i == s.active;
            let hovered = matches!(s.hover, Hit::Tab(h) | Hit::CloseTab(h) if h == i);
            if active || hovered {
                // The lower corners reach below the strip and are covered.
                let old = c.push_clip(r);
                let shape = Rect { y1: r.y1 + self.px(10.0), ..r };
                c.fill_round(shape, 8.0 * k, if active { t.bar } else { t.bar.with_opacity(0.45) });
                c.clip = old;
            } else if i > 0 && i != s.active + 1 {
                c.fill(
                    Rect::new(r.x0, r.y0 + self.px(8.0), self.px(1.0).max(1), self.px(16.0)),
                    t.faint.with_opacity(0.4),
                );
            }
            let close = self.close(r).filter(|_| active || hovered);
            let right = close.map_or(r.x1 - self.px(8.0), |c| c.x0 - self.px(2.0));
            let mut left = r.x0 + self.px(12.0);
            if *loading {
                let y = (r.y0 + r.y1) / 2;
                c.fill_round(Rect::new(left, y - self.px(3.0), self.px(6.0), self.px(6.0)), 3.0 * k, t.accent);
                left += self.px(12.0);
            }
            let color = if active { t.text } else { t.faint };
            self.label(c, fonts, title, Rect { x0: left, x1: right, ..r }, color, false);
            if let Some(b) = close {
                if s.hover == Hit::CloseTab(i) {
                    c.fill_round(b, 10.0 * k, t.faint.with_opacity(0.25));
                }
                self.cross(c, b, 3.5, t.faint);
            }
        }
        let b = self.new_tab(s.tabs.len());
        if s.hover == Hit::NewTab {
            c.fill_round(b, 6.0 * k, t.faint.with_opacity(0.2));
        }
        let (mx, my) = center(b);
        c.line((mx - 5.0 * k, my), (mx + 5.0 * k, my), 1.5 * k, t.text);
        c.line((mx, my - 5.0 * k), (mx, my + 5.0 * k), 1.5 * k, t.text);

        for (i, (hit, enabled)) in
            [(Hit::Back, s.can_back), (Hit::Forward, s.can_forward), (Hit::Reload, true)].into_iter().enumerate()
        {
            let r = self.button(i);
            if s.hover == hit && enabled {
                c.fill_round(r, 6.0 * k, t.faint.with_opacity(0.18));
            }
            let color = if enabled { t.text } else { t.faint.with_opacity(0.45) };
            let (x, y) = center(r);
            match hit {
                Hit::Reload if s.loading => {
                    let d = 4.5 * k;
                    c.line((x - d, y - d), (x + d, y + d), 1.6 * k, color);
                    c.line((x - d, y + d), (x + d, y - d), 1.6 * k, color);
                }
                Hit::Reload => self.reload_icon(c, x, y, 1.0, color),
                _ => {
                    let d = if hit == Hit::Back { -1.0 } else { 1.0 } * k;
                    c.line((x - 6.0 * d, y), (x + 6.0 * d, y), 1.6 * k, color);
                    c.line((x + 6.0 * d, y), (x + 1.5 * d, y - 4.5 * k), 1.6 * k, color);
                    c.line((x + 6.0 * d, y), (x + 1.5 * d, y + 4.5 * k), 1.6 * k, color);
                }
            }
        }
        self.address(c, fonts, t, s);
    }

    pub fn paint(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, s: &State) {
        if !self.full && c.clip.y0 < self.page_area().y0 {
            self.paint_bars(c, fonts, t, s);
        }
        let k = self.scale;
        if let Some(m) = &s.trouble {
            self.paint_trouble(c, fonts, t, s.hover, m);
        } else if let Some(r) = self.thumb(s.scroll) {
            let o = if s.hover == Hit::ScrollBar { 0.75 } else { 0.45 };
            c.fill_round(r, 4.0 * k, Color(0xFF70_7F87).with_opacity(o));
        }
        if let Some(r) = self.across(s.across).filter(|_| s.trouble.is_none()) {
            c.fill_round(r, 4.0 * k, Color(0xFF70_7F87).with_opacity(0.45));
        }
        if s.frozen {
            self.paint_thaw(c, s.hover == Hit::Thaw, s.loading);
        }
        if let Some(f) = &s.find {
            self.paint_find(c, fonts, t, s.hover, f);
        }
        if let Some(n) = &s.notice {
            self.paint_notice(c, fonts, t, s.hover, n);
        }
        if let Some(d) = &s.dialog {
            self.paint_dialog(c, fonts, t, s.hover, d);
        }
        if let Some(link) = s.link {
            let style = self.font(false);
            let short: String = link.chars().take(160).collect();
            let w = ((fonts.shape(&short, &style).width * k) as i32 + self.px(17.0)).min(self.width * 3 / 4);
            let r = Rect::new(0, self.height - self.px(24.0), w, self.px(24.0));
            c.fill(r, t.line);
            c.fill(Rect { y0: r.y0 + 1, x1: r.x1 - 1, ..r }, t.bar);
            self.label(c, fonts, &short, Rect { x0: r.x0 + self.px(8.0), x1: r.x1 - self.px(4.0), ..r }, t.text, false);
        }
        if let Some((tab, title, text)) = s.tip.filter(|_| !self.full) {
            self.paint_tip(c, fonts, t, self.tab(tab, s.tabs.len()), title, text);
        }
        if !s.suggested.0.is_empty() && !self.full {
            self.paint_suggestions(c, fonts, t, s);
        }
        if let Some(m) = s.menu {
            self.paint_menu(c, fonts, t, s.hover, m);
        }
    }

    fn paint_suggestions(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, s: &State) {
        let (all, chosen) = s.suggested;
        let (first, last) = (self.suggestion(0), self.suggestion(all.len() - 1));
        let edge = self.px(5.0);
        self.panel(c, t, Rect { y0: first.y0 - edge, y1: last.y1 + edge, ..first });
        for (i, (title, address)) in all.iter().enumerate() {
            let r = self.suggestion(i);
            let inner = Rect { x0: r.x0 + edge, x1: r.x1 - edge, ..r };
            if chosen == Some(i) || s.hover == Hit::Suggestion(i) {
                let o = if chosen == Some(i) { 0.28 } else { 0.14 };
                c.fill_round(inner, 5.0 * self.scale, t.accent.with_opacity(o));
            }
            let r = Rect { x0: r.x0 + self.px(14.0), x1: r.x1 - self.px(14.0), ..r };
            let title = if title.is_empty() { address } else { title };
            // The address always keeps some room.
            let half = Rect { x1: r.x0 + (r.x1 - r.x0) * 3 / 5, ..r };
            let w = self.label(c, fonts, title, half, t.text, false).min(half.x1 - half.x0);
            let rest = Rect { x0: r.x0 + w + self.px(14.0), ..r };
            self.label(c, fonts, address, rest, t.accent, false);
        }
    }

    fn paint_menu(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, hover: Hit, m: &Menu) {
        let window = (self.width, self.height);
        self.panel(c, t, m.area(window, self.scale));
        for (i, (r, line)) in m.places(window, self.scale).into_iter().zip(&m.lines).enumerate() {
            let Some((name, _, can)) = line else {
                let y = (r.y0 + r.y1) / 2;
                c.fill(
                    Rect { x0: r.x0 + self.px(10.0), x1: r.x1 - self.px(10.0), y0: y, y1: y + self.px(1.0).max(1) },
                    t.line,
                );
                continue;
            };
            if hover == Hit::Menu(Some(i)) {
                let r = Rect { x0: r.x0 + self.px(5.0), x1: r.x1 - self.px(5.0), ..r };
                c.fill_round(r, 5.0 * self.scale, t.accent.with_opacity(0.22));
            }
            let color = if *can { t.text } else { t.faint.with_opacity(0.6) };
            self.label(c, fonts, name, Rect { x0: r.x0 + self.px(16.0), x1: r.x1 - self.px(10.0), ..r }, color, false);
        }
    }

    fn paint_tip(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, tab: Rect, title: &str, text: &str) {
        let wide = |s: &str, bold| (fonts.shape(s, &self.font(bold)).width * self.scale) as i32;
        let title: String = title.chars().take(100).collect();
        let w = (wide(&title, true).max(wide(text, false)) + self.px(26.0)).min(self.px(320.0)).min(self.width);
        let r = Rect::new(tab.x0.min(self.width - w).max(0), tab.y1 + self.px(4.0), w, self.px(54.0));
        self.panel(c, t, r);
        let line = |y: f32| {
            let y0 = r.y0 + self.px(y);
            Rect { x0: r.x0 + self.px(12.0), x1: r.x1 - self.px(12.0), y0, y1: y0 + self.px(22.0) }
        };
        self.label(c, fonts, &title, line(5.0), t.text, true);
        self.label(c, fonts, text, line(27.0), t.faint, false);
    }

    /// A green disc with an arrow that goes round.
    fn paint_thaw(&self, c: &mut Canvas, hovered: bool, loading: bool) {
        let r = self.thaw();
        let o = if loading { 0.45 } else { 1.0 };
        let edge = |n: i32| Rect { x0: r.x0 - n, y0: r.y0 - n, x1: r.x1 + n, y1: r.y1 + n };
        let around = edge(self.px(4.0));
        c.fill_round(around, (around.x1 - around.x0) as f32 / 2.0, Color::WHITE.with_opacity(0.85 * o));
        let green = if hovered { Color(0xFF17_8A45) } else { Color(0xFF1F_A855) };
        c.fill_round(r, (r.x1 - r.x0) as f32 / 2.0, green.with_opacity(o));
        let (x, y) = center(r);
        self.reload_icon(c, x, y, 3.4, Color::WHITE);
    }

    fn cross(&self, c: &mut Canvas, r: Rect, d: f32, color: Color) {
        let ((x, y), d) = (center(r), d * self.scale);
        c.line((x - d, y - d), (x + d, y + d), 1.4 * self.scale, color);
        c.line((x - d, y + d), (x + d, y - d), 1.4 * self.scale, color);
    }

    /// A raised box over the page.
    fn panel(&self, c: &mut Canvas, t: &Theme, r: Rect) {
        let one = self.px(1.0).max(1);
        let outer = Rect { x0: r.x0 - one, y0: r.y0 - one, x1: r.x1 + one, y1: r.y1 + one };
        c.fill_round(outer, 9.0 * self.scale, t.line);
        c.fill_round(r, 8.0 * self.scale, t.bar);
    }

    fn paint_find(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, hover: Hit, f: &Find) {
        let k = self.scale;
        let old = c.push_clip(self.page_area());
        let bar = self.find_bar();
        // Hangs from the toolbar.
        self.panel(c, t, Rect { y0: bar.y0 - self.px(10.0), ..bar });
        let buttons = [Hit::FindPrevious, Hit::FindNext, Hit::FindClose];
        for (i, hit) in buttons.into_iter().enumerate() {
            let r = self.find_button(i as i32);
            if hover == hit {
                c.fill_round(r, 6.0 * k, t.faint.with_opacity(0.18));
            }
            let (x, y) = center(r);
            let d = match hit {
                Hit::FindPrevious => -1.0,
                Hit::FindNext => 1.0,
                _ => {
                    self.cross(c, r, 4.0, t.text);
                    continue;
                }
            };
            c.line((x - 5.0 * k, y - 2.5 * d * k), (x, y + 2.5 * d * k), 1.6 * k, t.text);
            c.line((x + 5.0 * k, y - 2.5 * d * k), (x, y + 2.5 * d * k), 1.6 * k, t.text);
        }
        let empty = f.field.text.trim().is_empty();
        let count = match f.count {
            _ if empty => String::new(),
            0 => "Nincs találat".into(),
            n => format!("{}/{n}", f.current + 1),
        };
        let w = (fonts.shape(&count, &self.font(false)).width * k) as i32;
        let end = self.find_button(0).x0 - self.px(8.0);
        self.label(c, fonts, &count, Rect { x0: end - w, x1: end, ..bar }, t.faint, false);
        let inner = Rect { x0: bar.x0 + self.px(14.0), x1: end - w - self.px(8.0), ..bar };
        self.edit(c, fonts, t, f.field, inner, "Keresés az oldalon");
        c.clip = old;
    }

    fn paint_trouble(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, hover: Hit, m: &Trouble) {
        c.fill(self.page_area(), t.strip);
        let r = self.trouble();
        let mut style = ComputedStyle::clone(&self.font(true));
        style.font_size = 24.0;
        let title = fonts.shape(m.title, &style);
        let ascent = fonts.metrics(&style).ascent * self.scale;
        c.text(fonts, &title, r.x0 as f32, r.y0 as f32 + ascent, self.scale, t.text);
        for (i, line) in m.text.iter().enumerate() {
            let y = r.y0 + self.px(44.0) + self.px(22.0) * i as i32;
            self.label(c, fonts, line, Rect { y0: y, y1: y + self.px(22.0), ..r }, t.faint, false);
        }
        self.push_button(c, fonts, t, self.again(), "Újratöltés", true, hover == Hit::Again);
        for (i, line) in m.why.iter().enumerate() {
            let y = self.again().y1 + self.px(18.0) + self.px(18.0) * i as i32;
            self.label(c, fonts, line, Rect { y0: y, y1: y + self.px(18.0), x1: self.width, ..r }, t.faint, false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_button(
        &self,
        c: &mut Canvas,
        fonts: &FontContext,
        t: &Theme,
        b: Rect,
        text: &str,
        main: bool,
        hover: bool,
    ) {
        let color = if main { t.accent.with_opacity(if hover { 1.0 } else { 0.85 }) } else { t.field };
        c.fill_round(b, 6.0 * self.scale, color);
        let w = (fonts.shape(text, &self.font(true)).width * self.scale) as i32;
        let x0 = (b.x0 + b.x1 - w) / 2;
        self.label(c, fonts, text, Rect { x0, ..b }, if main { Color::WHITE } else { t.text }, true);
    }

    fn paint_dialog(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, hover: Hit, d: &Dialog) {
        c.fill(self.page_area(), Color(0x6600_0000));
        let r = self.dialog();
        self.panel(c, t, r);
        let line = |i: i32| {
            let y = r.y0 + self.px(12.0) + self.px(22.0) * i;
            Rect { x0: r.x0 + self.px(16.0), x1: r.x1 - self.px(16.0), y0: y, y1: y + self.px(22.0) }
        };
        self.label(c, fonts, d.title, line(0), t.faint, false);
        let room = if d.field.is_some() { 3 } else { 5 };
        let (style, width) = (self.font(false), (line(0).x1 - line(0).x0) as f32 / self.scale);
        let mut lines: Vec<String> = Vec::new();
        for part in d.text.lines().take(room) {
            let mut now = String::new();
            for word in part.split(' ').take(200) {
                let longer = if now.is_empty() { word.to_string() } else { format!("{now} {word}") };
                if fonts.shape(&longer, &style).width > width && !now.is_empty() {
                    lines.push(std::mem::replace(&mut now, word.into()));
                } else {
                    now = longer;
                }
            }
            lines.push(now);
        }
        for (i, l) in lines.iter().take(room).enumerate() {
            self.label(c, fonts, l, line(i as i32 + 1), t.text, false);
        }
        if let Some(f) = d.field {
            let b = line(4);
            let b = Rect { y0: b.y0 + self.px(4.0), y1: b.y0 + self.px(36.0), ..b };
            let mut field = |b: Rect, f: &TextField, hint: &str| {
                c.fill_round(b, 6.0 * self.scale, t.field);
                self.edit(c, fonts, t, f, Rect { x0: b.x0 + self.px(10.0), x1: b.x1 - self.px(10.0), ..b }, hint);
            };
            match d.password {
                Some(p) => {
                    let middle = (b.x0 + b.x1) / 2;
                    field(Rect { x1: middle - self.px(5.0), ..b }, f, "Név");
                    field(Rect { x0: middle + self.px(5.0), ..b }, &p.dots(), "Jelszó");
                }
                None => field(b, f, ""),
            }
        }
        let (all, picked) = d.choices;
        if !all.is_empty() {
            let (first, last) = (self.choice(0), self.choice(all.len() - 1));
            self.panel(c, t, Rect { y0: first.y0 - self.px(4.0), y1: last.y1 + self.px(4.0), ..first });
        }
        for (i, text) in all.iter().enumerate() {
            let r = self.choice(i);
            if i == picked || hover == Hit::Choice(i) {
                let color = if i == picked { t.accent } else { t.field };
                let inside = Rect { x0: r.x0 + self.px(4.0), x1: r.x1 - self.px(4.0), ..r };
                c.fill_round(inside, 6.0 * self.scale, color);
            }
            let color = if i == picked { Color::WHITE } else { t.text };
            self.label(c, fonts, text, Rect { x0: r.x0 + self.px(16.0), x1: r.x1 - self.px(16.0), ..r }, color, false);
        }
        let (accept, cancel) = d.buttons;
        self.push_button(c, fonts, t, self.dialog_button(0), accept, true, hover == Hit::Accept);
        if let Some(text) = cancel {
            self.push_button(c, fonts, t, self.dialog_button(1), text, false, hover == Hit::Cancel);
        }
    }

    fn paint_notice(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, hover: Hit, n: &Notice) {
        let k = self.scale;
        let r = self.notice();
        self.panel(c, t, r);
        let text = Rect { x0: r.x0 + self.px(14.0), x1: self.close_notice().x0 - self.px(4.0), ..r };
        let middle = (r.y0 + r.y1) / 2;
        self.label(
            c,
            fonts,
            n.title,
            Rect { y0: r.y0 + self.px(6.0), y1: middle + self.px(2.0), ..text },
            t.text,
            true,
        );
        let below = Rect { y0: middle, y1: r.y1 - self.px(6.0), x1: r.x1 - self.px(14.0), ..text };
        self.label(c, fonts, n.detail, below, t.faint, false);
        if let Some(p) = n.progress {
            let track = Rect::new(text.x0, r.y1 - self.px(5.0), r.x1 - self.px(14.0) - text.x0, self.px(2.0).max(1));
            c.fill(track, t.field);
            let w = (track.x1 - track.x0) as f32 * p.clamp(0.0, 1.0);
            c.fill(Rect { x1: track.x0 + w as i32, ..track }, t.accent);
        }
        let b = self.close_notice();
        if hover == Hit::CloseNotice {
            c.fill_round(b, 13.0 * k, t.faint.with_opacity(0.2));
        }
        self.cross(c, b, 3.5, t.faint);
    }

    fn bookmark_icon(&self, c: &mut Canvas, t: &Theme, set: bool, hovered: bool) {
        let k = self.scale;
        let (x, y) = center(self.bookmark());
        let (w, h) = (4.5 * k, 6.5 * k);
        let color = if set || hovered { t.accent } else { t.faint };
        let notch = |dx: f32| h - (1.0 - dx.abs() / w) * 4.0 * k;
        if set {
            // Column by column, because the lower edge has a notch.
            for px in (x - w).round() as i32..(x + w).round() as i32 {
                let bottom = y + notch(px as f32 + 0.5 - x);
                c.fill(Rect { x0: px, y0: (y - h) as i32, x1: px + 1, y1: bottom as i32 }, color);
            }
        }
        let corners = [(-w, -h), (w, -h), (w, h), (0.0, h - 4.0 * k), (-w, h), (-w, -h)];
        for p in corners.windows(2) {
            c.line((x + p[0].0, y + p[0].1), (x + p[1].0, y + p[1].1), 1.4 * k, color);
        }
    }

    fn reload_icon(&self, c: &mut Canvas, x: f32, y: f32, size: f32, color: Color) {
        let k = self.scale * size;
        let at = |deg: f32| {
            let a = deg.to_radians();
            (x + 5.5 * k * a.cos(), y + 5.5 * k * a.sin())
        };
        // Three quarters of a circle, opaque so that joints do not show.
        for i in 0..42 {
            c.line(at(-20.0 + 7.0 * i as f32), at(-13.0 + 7.0 * i as f32), 1.6 * k, color);
        }
        let (ex, ey) = at(-20.0);
        c.line((ex, ey), (ex, ey - 4.5 * k), 1.6 * k, color);
        c.line((ex, ey), (ex - 4.5 * k, ey), 1.6 * k, color);
    }

    fn address(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, s: &State) {
        let k = self.scale;
        let a = s.address;
        let field = self.field();
        c.fill_round(field, 7.0 * k, if a.focused { t.bar } else { t.field });
        if a.focused {
            c.stroke_round(field, 7.0 * k, self.px(2.0).max(1), t.accent);
        }
        self.edit(c, fonts, t, a, self.address_text(s.sealed.is_some()), "Keresés vagy webcím");
        if let Some(good) = s.sealed {
            self.seal_icon(c, t, good, s.hover == Hit::Seal);
        }
        self.bookmark_icon(c, t, s.bookmarked, s.hover == Hit::Bookmark);
    }

    /// The mark in front of the address.
    fn seal(&self) -> Rect {
        let field = self.field();
        Rect { x1: field.x0 + self.px(30.0), ..field }
    }

    /// A lock, or one that is crossed out.
    fn seal_icon(&self, c: &mut Canvas, t: &Theme, good: bool, hovered: bool) {
        let k = self.scale;
        let (x, y) = center(self.seal());
        let (x, y) = (x + 1.5 * k, y + 2.0 * k);
        let color = match good {
            true if hovered => t.text,
            true => t.faint,
            false => Color(0xFFD9_3025),
        };
        let body = Rect {
            x0: (x - 5.0 * k) as i32,
            y0: (y - 1.5 * k) as i32,
            x1: (x + 5.0 * k) as i32,
            y1: (y + 5.5 * k) as i32,
        };
        c.fill_round(body, 1.5 * k, color);
        for (a, b) in [
            ((-3.0, -1.5), (-3.0, -4.5)),
            ((-3.0, -4.5), (-1.5, -6.5)),
            ((-1.5, -6.5), (1.5, -6.5)),
            ((1.5, -6.5), (3.0, -4.5)),
            ((3.0, -4.5), (3.0, -1.5)),
        ] {
            c.line((x + a.0 * k, y + a.1 * k), (x + b.0 * k, y + b.1 * k), 1.4 * k, color);
        }
        if !good {
            c.line((x - 7.0 * k, y - 6.5 * k), (x + 7.0 * k, y + 6.0 * k), 3.4 * k, t.field);
            c.line((x - 7.0 * k, y - 6.5 * k), (x + 7.0 * k, y + 6.0 * k), 1.5 * k, color);
        }
    }

    fn address_text(&self, sealed: bool) -> Rect {
        let field = self.field();
        Rect { x0: field.x0 + self.px(if sealed { 32.0 } else { 12.0 }), x1: self.bookmark().x0, ..field }
    }

    /// The place in the address that is nearest to a point.
    pub fn address_at(&self, fonts: &FontContext, a: &TextField, sealed: bool, x: i32) -> usize {
        let (inner, style) = (self.address_text(sealed), self.font(false));
        let to = |at: usize| (fonts.shape(&a.text[..at], &style).width * self.scale) as i32;
        let shift = if a.focused { (to(a.cursor) - (inner.x1 - inner.x0) + 2).max(0) } else { 0 };
        let places = a.text.char_indices().map(|c| c.0).chain([a.text.len()]);
        places.min_by_key(|p| (inner.x0 - shift + to(*p) - x).abs()).unwrap_or(0)
    }

    /// The contents of a text field.
    fn edit(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, a: &TextField, inner: Rect, hint: &str) {
        let k = self.scale;
        if inner.is_empty() {
            return;
        }
        if a.text.is_empty() {
            self.label(c, fonts, hint, inner, t.faint, false);
        }
        let style = self.font(false);
        let to = |at: usize| (fonts.shape(&a.text[..at], &style).width * k) as i32;
        let to_cursor = to(a.cursor);
        // Keep the cursor in view when the text is longer than the field.
        let shift = if a.focused { (to_cursor - (inner.x1 - inner.x0) + 2).max(0) } else { 0 };
        let old = c.push_clip(inner);
        let text = Rect { x0: inner.x0 - shift, ..inner };
        let (middle, half) = ((inner.y0 + inner.y1) / 2, self.px(9.0));
        let (y0, y1) = (middle - half, middle + half);
        let selected = a.selection();
        if a.focused && !selected.is_empty() {
            let (x0, x1) = (text.x0 + to(selected.start), text.x0 + to(selected.end));
            c.fill(Rect { x0, y0, x1, y1 }, t.accent.with_opacity(0.3));
        }
        self.label(c, fonts, &a.text, text, t.text, false);
        if a.focused && selected.is_empty() {
            c.fill(Rect::new(text.x0 + to_cursor, y0, self.px(1.0).max(1), y1 - y0), t.text);
        }
        c.clip = old;
    }
}

fn center(r: Rect) -> (f32, f32) {
    ((r.x0 + r.x1) as f32 / 2.0, (r.y0 + r.y1) as f32 / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing() {
        let mut a = TextField::default();
        a.set("abc");
        a.focus();
        a.insert("ű\n");
        assert_eq!((a.text.as_str(), a.cursor), ("ű", 2));
        a.insert("x");
        a.key("ArrowLeft", Default::default());
        a.delete(false, false);
        assert_eq!((a.text.as_str(), a.cursor), ("x", 0));
        a.delete(false, false);
        a.delete(true, false);
        a.delete(true, false);
        assert_eq!(a.text, "");
    }

    #[test]
    fn hit_testing() {
        let c = Chrome { width: 1000, height: 700, scale: 1.0, full: false, below: 0 };
        let (no, over) = ((0.0, 0.0, 0.0), Overlays::default());
        assert_eq!(c.hit(20, 20, 2, no, over), Hit::Tab(0));
        assert_eq!(c.hit(8 + 230 - 17, 20, 2, no, over), Hit::CloseTab(0));
        assert_eq!(c.hit(8 + 460 + 15, 20, 2, no, over), Hit::NewTab);
        assert_eq!(c.hit(20, 58, 2, no, over), Hit::Back);
        assert_eq!(c.hit(500, 58, 2, no, over), Hit::Address);
        assert_eq!(c.hit(995, 300, 2, no, over), Hit::Page);
        assert_eq!(c.hit(995, 300, 2, (0.0, 5000.0, 620.0), over), Hit::ScrollBar);
        assert_eq!(c.hit(975, 58, 2, no, over), Hit::Bookmark);
        assert_eq!(c.hit(960, 100, 2, no, over), Hit::Page);
        assert_eq!(c.hit(130, 58, 2, no, over), Hit::Address);
        assert_eq!(c.hit(130, 58, 2, no, Overlays { seal: true, ..over }), Hit::Seal);
        let over = Overlays { dialog: Some(true), ..Default::default() };
        assert_eq!(c.hit(690, 280, 2, no, over), Hit::Accept);
        assert_eq!(c.hit(580, 280, 2, no, over), Hit::Cancel);
        assert_eq!(c.hit(100, 600, 2, no, over), Hit::Dialog);
        assert_eq!(c.hit(20, 58, 2, no, over), Hit::Back);
        let over = Overlays { find: true, notice: true, ..Default::default() };
        assert_eq!(c.hit(960, 100, 2, no, over), Hit::FindClose);
        assert_eq!(c.hit(700, 100, 2, no, over), Hit::FindField);
        assert_eq!(c.hit(900, 660, 2, no, over), Hit::Notice);
        let t = Chrome { below: 200, ..c };
        let over = Overlays::default();
        assert_eq!(
            [450, 502, 510, 699].map(|y| t.hit(100, y, 2, no, over)),
            [Hit::Page, Hit::ToolsEdge, Hit::Tools, Hit::Tools]
        );
        let c = Chrome { below: 0, ..t };
        // Dragging over the free track covers the whole page.
        let s = (0.0, 6200.0, 620.0);
        assert!((c.drag_to_scroll(558.0, s) - 5580.0).abs() < 15.0);
    }
}
