//! A small window above all others that only shows a film.

use crate::frames::SMALL;
use crate::proto::TabInput;
use crate::sites::{Screen, Site};
use fastshark_engine::css::color::Color;
use fastshark_engine::paint::{Canvas, Rect};
use fastshark_engine::script::Small;
use std::num::NonZeroU32;
use std::sync::Arc;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, OwnedDisplayHandle};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowLevel};

type Surface = softbuffer::Surface<OwnedDisplayHandle, Arc<Window>>;

pub struct SmallWindow {
    pub window: Arc<Window>,
    surface: Surface,
    screen: Screen,
    site: Arc<Site>,
    /// The page or frame with the film, its document, and the tab around.
    pub of: (u64, u64),
    pub tab: u64,
    pub paused: bool,
    mouse: Option<(i32, i32)>,
    told: (u32, u32),
}

/// What the user wants of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wish {
    /// Closes it, and the film stops.
    Close,
    /// Closes it and shows the page.
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Close,
    Back,
    Toggle,
    Edge(ResizeDirection),
    Rest,
}

const WIDTH: f32 = 420.0;
/// Of a button, half of it.
const BUTTON: f32 = 17.0;

/// What lies at a point of a window of this size.
fn part((w, h): (i32, i32), k: f32, (x, y): (i32, i32)) -> Part {
    let near = |(a, b): (f32, f32), r: f32| (x as f32 - a).hypot(y as f32 - b) <= r * k;
    let edge = (6.0 * k) as i32;
    match (x < edge, x >= w - edge, y < edge, y >= h - edge) {
        (true, _, true, _) => return Part::Edge(ResizeDirection::NorthWest),
        (_, true, true, _) => return Part::Edge(ResizeDirection::NorthEast),
        (true, _, _, true) => return Part::Edge(ResizeDirection::SouthWest),
        (_, true, _, true) => return Part::Edge(ResizeDirection::SouthEast),
        (true, ..) => return Part::Edge(ResizeDirection::West),
        (_, true, ..) => return Part::Edge(ResizeDirection::East),
        (_, _, true, _) => return Part::Edge(ResizeDirection::North),
        (_, _, _, true) => return Part::Edge(ResizeDirection::South),
        _ => {}
    }
    let [close, back, toggle] = buttons((w, h), k);
    match () {
        () if near(close, BUTTON) => Part::Close,
        () if near(back, BUTTON) => Part::Back,
        () if near(toggle, 1.6 * BUTTON) => Part::Toggle,
        () => Part::Rest,
    }
}

/// The middles of the buttons.
fn buttons((w, h): (i32, i32), k: f32) -> [(f32, f32); 3] {
    let (w, h, side) = (w as f32, h as f32, 26.0 * k);
    [(w - side, side), (side, side), (w / 2.0, h / 2.0)]
}

impl SmallWindow {
    pub fn open(
        event_loop: &ActiveEventLoop,
        context: &softbuffer::Context<OwnedDisplayHandle>,
        site: Arc<Site>,
        of: (u64, u64),
        tab: u64,
        (w, h): (u32, u32),
    ) -> Option<SmallWindow> {
        let shape = (h.max(1) as f32 / w.max(1) as f32).clamp(0.3, 2.0);
        // Upright films would be too high otherwise.
        let width = WIDTH / shape.max(1.0);
        #[allow(unused_mut)]
        let mut attributes = Window::default_attributes()
            .with_title("Videó – Fastshark")
            .with_inner_size(LogicalSize::new(width, width * shape))
            .with_min_inner_size(LogicalSize::new(180.0, 100.0))
            .with_decorations(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop);
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attributes = attributes.with_skip_taskbar(true);
        }
        let window = Arc::new(event_loop.create_window(attributes).ok()?);
        if let Some(m) = window.current_monitor().or_else(|| event_loop.primary_monitor()) {
            // The corner next to the clock, above the bar with it.
            let (at, all, own) = (m.position(), m.size(), window.outer_size());
            let gap = (24.0 * m.scale_factor()) as i32;
            let x = at.x + all.width as i32 - own.width as i32 - gap;
            let y = at.y + all.height as i32 - own.height as i32 - 3 * gap;
            window.set_outer_position(PhysicalPosition::new(x.max(at.x), y.max(at.y)));
        }
        let surface = softbuffer::Surface::new(context, window.clone()).ok()?;
        window.request_redraw();
        let screen = Screen::default();
        Some(SmallWindow { window, surface, screen, site, of, tab, paused: false, mouse: None, told: (0, 0) })
    }

    pub fn tell(&self, what: Small) {
        self.site.tab(self.of.0, TabInput::Small(what));
    }

    /// The number of the process.
    pub fn site(&self) -> u64 {
        self.site.id
    }

    /// The process has drawn a picture.
    pub fn frame(&mut self, site: u64, buffer: u32, half: u8) {
        if self.screen.frame(site, SMALL, 0, buffer, half) {
            self.window.request_redraw();
        }
    }

    fn scale(&self) -> f32 {
        self.window.scale_factor() as f32
    }

    pub fn draw(&mut self) -> Option<()> {
        let PhysicalSize { width, height } = self.window.inner_size();
        let (w, h) = (NonZeroU32::new(width)?, NonZeroU32::new(height)?);
        self.screen.give_to(SMALL, Some(&self.site), width, height);
        let k = self.scale();
        let size = ((width as f32 / k).round() as u32, (height as f32 / k).round() as u32);
        if std::mem::replace(&mut self.told, size) != size {
            self.tell(Small::Size(size.0, size.1));
        }
        self.surface.resize(w, h).ok()?;
        let mut pixels = self.surface.buffer_mut().ok()?;
        pixels.fill(0);
        let whole = Rect::new(0, 0, width as i32, height as i32);
        if let Some((p, half)) = self.screen.of(SMALL, 0) {
            p.copy(half, &mut pixels, width as usize, whole);
        }
        if let Some(at) = self.mouse {
            let here = part((whole.x1, whole.y1), k, at);
            controls(&mut Canvas::new(&mut pixels, width, height), (whole.x1, whole.y1), k, self.paused, here);
        }
        self.window.pre_present_notify();
        pixels.present().ok()
    }

    pub fn event(&mut self, e: &WindowEvent) -> Option<Wish> {
        let PhysicalSize { width, height } = self.window.inner_size();
        let size = (width as i32, height as i32);
        let here = self.mouse.map(|m| part(size, self.scale(), m));
        match e {
            WindowEvent::RedrawRequested => {
                self.draw();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.window.request_redraw(),
            WindowEvent::CloseRequested => return Some(Wish::Close),
            WindowEvent::CursorMoved { position, .. } => {
                let new = (position.x as i32, position.y as i32);
                self.mouse = Some(new);
                let now = part(size, self.scale(), new);
                if here != Some(now) {
                    self.window.set_cursor(match now {
                        Part::Edge(d) => CursorIcon::from(d),
                        Part::Rest => CursorIcon::Default,
                        _ => CursorIcon::Pointer,
                    });
                    self.window.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.mouse = None;
                self.window.request_redraw();
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => match here? {
                Part::Close => return Some(Wish::Close),
                Part::Back => return Some(Wish::Back),
                Part::Toggle => self.tell(Small::Toggle),
                Part::Edge(d) => drop(self.window.drag_resize_window(d)),
                Part::Rest => drop(self.window.drag_window()),
            },
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                match event.logical_key {
                    Key::Named(NamedKey::Escape) => return Some(Wish::Close),
                    Key::Named(NamedKey::Space) => self.tell(Small::Toggle),
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }
}

/// The buttons, while the mouse is over the window.
fn controls(c: &mut Canvas, size: (i32, i32), k: f32, paused: bool, here: Part) {
    let white = Color(0xFFFF_FFFF);
    let [close, back, toggle] = buttons(size, k);
    let mut disc = |(x, y): (f32, f32), r: f32, part: Part| {
        let r = r * k;
        let color = Color(if here == part { 0xE030_4048 } else { 0x9010_181C });
        c.fill_round(Rect::new((x - r) as i32, (y - r) as i32, (2.0 * r) as i32, (2.0 * r) as i32), r, color);
    };
    disc(close, BUTTON, Part::Close);
    disc(back, BUTTON, Part::Back);
    disc(toggle, 1.6 * BUTTON, Part::Toggle);
    let mut line = |(x, y): (f32, f32), all: &[(f32, f32, f32, f32)], wide: f32| {
        for (a, b, d, e) in all {
            c.line((x + a * k, y + b * k), (x + d * k, y + e * k), wide * k, white);
        }
    };
    line(close, &[(-5.0, -5.0, 5.0, 5.0), (-5.0, 5.0, 5.0, -5.0)], 2.0);
    // An arrow into the corner of a page.
    line(back, &[(5.0, 5.0, -4.0, -4.0), (-4.0, -4.0, 2.0, -4.0), (-4.0, -4.0, -4.0, 2.0)], 2.0);
    if paused {
        // A triangle from lines side by side.
        let row = |i: i32| (-6.0 + i as f32 * 1.8, i as f32 - 9.0, -6.0 + i as f32 * 1.8, 9.0 - i as f32);
        line(toggle, &(0..9).map(row).collect::<Vec<_>>(), 2.2);
    } else {
        line(toggle, &[(-5.0, -8.0, -5.0, 8.0), (5.0, -8.0, 5.0, 8.0)], 4.5);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_things_are() {
        let at = |x, y| part((400, 225), 1.0, (x, y));
        assert_eq!((at(374, 26), at(26, 26), at(200, 112)), (Part::Close, Part::Back, Part::Toggle));
        assert_eq!(
            (at(0, 0), at(399, 224)),
            (Part::Edge(ResizeDirection::NorthWest), Part::Edge(ResizeDirection::SouthEast))
        );
        assert_eq!((at(100, 60), at(100, 224)), (Part::Rest, Part::Edge(ResizeDirection::South)));
    }
}
