//! The browser's own controls: tab strip, toolbar, scroll bar, link preview.
//! Drawn with the engine's canvas, so there is no separate UI toolkit.

use fastshark_engine::css::color::Color;
use fastshark_engine::paint::{Canvas, Rect};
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
    ScrollBar,
    Page,
    Nothing,
}

#[derive(Clone, Copy)]
pub struct Theme {
    strip: Color,
    bar: Color,
    field: Color,
    text: Color,
    faint: Color,
    accent: Color,
    line: Color,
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

/// Text being edited in the address bar or in a form.
#[derive(Default)]
pub struct TextField {
    pub text: String,
    pub cursor: usize,
    pub focused: bool,
    pub all_selected: bool,
    pub multiline: bool,
}

impl TextField {
    pub fn focus(&mut self) {
        self.focused = true;
        self.all_selected = !self.text.is_empty();
        self.cursor = self.text.len();
    }

    pub fn set(&mut self, text: &str) {
        *self = TextField { text: text.to_string(), cursor: text.len(), ..Default::default() };
    }

    pub fn insert(&mut self, s: &str) {
        if std::mem::take(&mut self.all_selected) {
            self.text.clear();
            self.cursor = 0;
        }
        let s: String = s.chars().filter(|c| !c.is_control() || *c == '\n' && self.multiline).collect();
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    pub fn step(&mut self, forward: bool) {
        if std::mem::take(&mut self.all_selected) {
            self.cursor = if forward { self.text.len() } else { 0 };
            return;
        }
        self.cursor = self.neighbour(forward);
    }

    fn neighbour(&self, forward: bool) -> usize {
        if forward {
            self.cursor + self.text[self.cursor..].chars().next().map_or(0, char::len_utf8)
        } else {
            self.cursor - self.text[..self.cursor].chars().next_back().map_or(0, char::len_utf8)
        }
    }

    pub fn delete(&mut self, forward: bool) {
        if std::mem::take(&mut self.all_selected) {
            self.text.clear();
            self.cursor = 0;
            return;
        }
        let other = self.neighbour(forward);
        self.text.replace_range(self.cursor.min(other)..self.cursor.max(other), "");
        self.cursor = self.cursor.min(other);
    }
}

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
    pub link: Option<&'a str>,
}

/// Geometry in device pixels.
pub struct Chrome {
    pub width: i32,
    pub height: i32,
    pub scale: f32,
}

impl Chrome {
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    pub fn page_area(&self) -> Rect {
        Rect { x0: 0, y0: self.px(HEIGHT).min(self.height), x1: self.width, y1: self.height }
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

    fn thumb(&self, scroll: (f32, f32, f32)) -> Option<Rect> {
        let (top, total, visible) = scroll;
        if total <= visible + 1.0 {
            return None;
        }
        let a = self.page_area();
        let track = (a.y1 - a.y0) as f32;
        let h = (visible / total * track).max(self.px(32.0) as f32).min(track);
        let y = top / (total - visible) * (track - h);
        Some(Rect::new(a.x1 - self.px(10.0), a.y0 + y as i32, self.px(8.0), h as i32))
    }

    /// Page scroll distance for a drag of the scroll bar by `dy` pixels.
    pub fn drag_to_scroll(&self, dy: f32, scroll: (f32, f32, f32)) -> f32 {
        let a = self.page_area();
        let Some(t) = self.thumb(scroll) else { return 0.0 };
        let free = (a.y1 - a.y0 - (t.y1 - t.y0)).max(1) as f32;
        dy / free * (scroll.1 - scroll.2)
    }

    pub fn hit(&self, x: i32, y: i32, tabs: usize, scroll: (f32, f32, f32)) -> Hit {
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

    pub fn paint(&self, c: &mut Canvas, fonts: &FontContext, t: &Theme, s: &State) {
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
                let (mx, my) = center(b);
                let d = 3.5 * k;
                c.line((mx - d, my - d), (mx + d, my + d), 1.4 * k, t.faint);
                c.line((mx - d, my + d), (mx + d, my - d), 1.4 * k, t.faint);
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
                Hit::Reload => self.reload_icon(c, x, y, color),
                _ => {
                    let d = if hit == Hit::Back { -1.0 } else { 1.0 } * k;
                    c.line((x - 6.0 * d, y), (x + 6.0 * d, y), 1.6 * k, color);
                    c.line((x + 6.0 * d, y), (x + 1.5 * d, y - 4.5 * k), 1.6 * k, color);
                    c.line((x + 6.0 * d, y), (x + 1.5 * d, y + 4.5 * k), 1.6 * k, color);
                }
            }
        }
        self.address(c, fonts, t, s);

        if let Some(r) = self.thumb(s.scroll) {
            let o = if s.hover == Hit::ScrollBar { 0.75 } else { 0.45 };
            c.fill_round(r, 4.0 * k, Color(0xFF70_7F87).with_opacity(o));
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
    }

    fn reload_icon(&self, c: &mut Canvas, x: f32, y: f32, color: Color) {
        let k = self.scale;
        let at = |deg: f32| {
            let a = deg.to_radians();
            (x + 5.5 * k * a.cos(), y + 5.5 * k * a.sin())
        };
        // Three quarters of a circle, opaque so that joints do not show.
        for i in 0..14 {
            c.line(at(-20.0 + 21.0 * i as f32), at(1.0 + 21.0 * i as f32), 1.6 * k, color);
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
        let inner = Rect { x0: field.x0 + self.px(12.0), x1: field.x1 - self.px(12.0), ..field };
        if inner.is_empty() {
            return;
        }
        if a.text.is_empty() {
            self.label(c, fonts, "Keresés vagy webcím", inner, t.faint, false);
        }
        let style = self.font(false);
        let to_cursor = (fonts.shape(&a.text[..a.cursor], &style).width * k) as i32;
        // Keep the cursor in view when the address is longer than the field.
        let shift = if a.focused { (to_cursor - (inner.x1 - inner.x0) + 2).max(0) } else { 0 };
        let old = c.push_clip(inner);
        let text = Rect { x0: inner.x0 - shift, ..inner };
        let (y0, y1) = (field.y0 + self.px(7.0), field.y1 - self.px(7.0));
        if a.focused && a.all_selected {
            let w = (fonts.shape(&a.text, &style).width * k) as i32;
            c.fill(Rect { x0: text.x0, y0, x1: text.x0 + w, y1 }, t.accent.with_opacity(0.3));
        }
        self.label(c, fonts, &a.text, text, t.text, false);
        if a.focused && !a.all_selected {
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
        a.step(false);
        a.delete(false);
        assert_eq!((a.text.as_str(), a.cursor), ("x", 0));
        a.delete(false);
        a.delete(true);
        a.delete(true);
        assert_eq!(a.text, "");
    }

    #[test]
    fn hit_testing() {
        let c = Chrome { width: 1000, height: 700, scale: 1.0 };
        let no = (0.0, 0.0, 0.0);
        assert_eq!(c.hit(20, 20, 2, no), Hit::Tab(0));
        assert_eq!(c.hit(8 + 230 - 17, 20, 2, no), Hit::CloseTab(0));
        assert_eq!(c.hit(8 + 460 + 15, 20, 2, no), Hit::NewTab);
        assert_eq!(c.hit(20, 58, 2, no), Hit::Back);
        assert_eq!(c.hit(500, 58, 2, no), Hit::Address);
        assert_eq!(c.hit(995, 300, 2, no), Hit::Page);
        assert_eq!(c.hit(995, 300, 2, (0.0, 5000.0, 620.0)), Hit::ScrollBar);
        // Dragging over the free track covers the whole page.
        let s = (0.0, 6200.0, 620.0);
        assert!((c.drag_to_scroll(558.0, s) - 5580.0).abs() < 15.0);
    }
}
