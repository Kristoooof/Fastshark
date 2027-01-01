//! The menu of the right mouse button: what is in it, and where it lies.

use crate::proto::Under;
use fastshark_engine::Url;
use fastshark_engine::paint::Rect;

/// What a line of the menu does.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open(Url),
    Save(Url),
    /// Puts this into the clipboard.
    Text(String),
    Copy {
        cut: bool,
    },
    Paste,
    All,
    Go(isize),
    Reload,
    /// The film of the page gets a small window of its own.
    Small,
    Bookmark,
    /// Shows the element under the mouse in the inspector.
    Inspect,
    CloseTab(u64),
    CloseOthers(u64),
    Double(u64),
    Reopen,
    /// All tabs of the last time.
    Restore,
    /// Nobody shall see this tab any more.
    Unshare(u64),
}

/// A line; without an action it is a gap between two groups.
pub type Line = Option<(&'static str, Act, bool)>;

pub struct Menu {
    /// The corner next to the mouse, in pixels of the window.
    pub at: (i32, i32),
    pub lines: Vec<Line>,
    /// Where it was asked for: only there the actions make sense.
    pub tab: u64,
}

fn line(name: &'static str, act: Act) -> Line {
    Some((name, act, true))
}

fn is_web(u: &Url) -> bool {
    matches!(u.scheme(), "http" | "https")
}

/// For a place in a page. Addresses come from the process of the page, so only
/// those of the web count.
pub fn for_page(u: Under, can_back: bool, can_forward: bool, can_paste: bool) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(l) = u.link.filter(is_web) {
        out.push(line("Hivatkozás megnyitása új lapon", Act::Open(l.clone())));
        out.push(line("Hivatkozás mentése", Act::Save(l.clone())));
        out.push(line("Hivatkozás címének másolása", Act::Text(l.into())));
        out.push(None);
    }
    if let Some(i) = u.image.filter(is_web) {
        out.push(line("Kép megnyitása új lapon", Act::Open(i.clone())));
        out.push(line("Kép mentése", Act::Save(i.clone())));
        out.push(line("Kép címének másolása", Act::Text(i.into())));
        out.push(None);
    }
    if u.editable {
        out.push(Some(("Kivágás", Act::Copy { cut: true }, u.selected)));
        out.push(Some(("Másolás", Act::Copy { cut: false }, u.selected)));
        out.push(Some(("Beillesztés", Act::Paste, can_paste)));
        out.push(line("Az összes kijelölése", Act::All));
    } else if u.selected {
        out.push(line("Másolás", Act::Copy { cut: false }));
    }
    let is_plain = out.is_empty();
    if u.film {
        out.push(line("Videó külön kis ablakban", Act::Small));
        out.push(None);
    }
    if is_plain {
        out.push(Some(("Vissza", Act::Go(-1), can_back)));
        out.push(Some(("Előre", Act::Go(1), can_forward)));
        out.push(line("Újratöltés", Act::Reload));
        out.push(None);
        out.push(line("Könyvjelző", Act::Bookmark));
        out.push(line("Az összes kijelölése", Act::All));
    }
    if out.last().is_some_and(Option::is_some) {
        out.push(None);
    }
    out.push(line("Vizsgálat", Act::Inspect));
    out
}

pub fn for_tab(id: u64, others: bool, closed: bool, before: bool, shared: bool) -> Vec<Line> {
    let stop = [line("Lap megosztásának vége", Act::Unshare(id)), None];
    let all = [
        line("Lap megkettőzése", Act::Double(id)),
        None,
        line("Lap bezárása", Act::CloseTab(id)),
        Some(("A többi lap bezárása", Act::CloseOthers(id), others)),
        Some(("Bezárt lap újranyitása", Act::Reopen, closed)),
        Some(("Legutóbbi lapok visszaállítása", Act::Restore, before)),
    ];
    stop.into_iter().filter(|_| shared).chain(all).collect()
}

/// For the address and the other fields of the window.
pub fn for_field(selected: bool, can_paste: bool) -> Vec<Line> {
    vec![
        Some(("Kivágás", Act::Copy { cut: true }, selected)),
        Some(("Másolás", Act::Copy { cut: false }, selected)),
        Some(("Beillesztés", Act::Paste, can_paste)),
        line("Az összes kijelölése", Act::All),
    ]
}

const WIDTH: f32 = 270.0;
const LINE: f32 = 28.0;
const GAP: f32 = 9.0;
const EDGE: f32 = 5.0;

impl Menu {
    fn heights(&self, k: f32) -> impl Iterator<Item = i32> {
        self.lines.iter().map(move |l| ((if l.is_some() { LINE } else { GAP }) * k).round() as i32)
    }

    /// All of it, inside of a window of this size.
    pub fn area(&self, (width, height): (i32, i32), k: f32) -> Rect {
        let edge = (EDGE * k).round() as i32;
        let (w, h) = ((WIDTH * k) as i32, self.heights(k).sum::<i32>() + 2 * edge);
        let x = if self.at.0 + w > width { self.at.0 - w } else { self.at.0 };
        let y = if self.at.1 + h > height { self.at.1 - h } else { self.at.1 };
        Rect::new(x.clamp(0, (width - w).max(0)), y.clamp(0, (height - h).max(0)), w, h)
    }

    pub fn places(&self, window: (i32, i32), k: f32) -> Vec<Rect> {
        let a = self.area(window, k);
        let mut y = a.y0 + (EDGE * k).round() as i32;
        let place = |h: i32| {
            y += h;
            Rect { x0: a.x0, x1: a.x1, y0: y - h, y1: y }
        };
        self.heights(k).map(place).collect()
    }

    /// The line that can be used at this point.
    pub fn line_at(&self, window: (i32, i32), k: f32, x: i32, y: i32) -> Option<usize> {
        let i = self.places(window, k).iter().position(|r| r.contains(x, y))?;
        self.lines[i].as_ref().filter(|l| l.2).map(|_| i)
    }

    /// The next line that can be used, for the keyboard.
    pub fn step(&self, from: Option<usize>, by: isize) -> Option<usize> {
        let n = self.lines.len() as isize;
        let start = from.map_or(if by > 0 { -1 } else { n }, |f| f as isize);
        let next = |i: isize| (start + by * i).rem_euclid(n.max(1)) as usize;
        (1..=n).map(next).find(|i| self.lines[*i].as_ref().is_some_and(|l| l.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(l: &[Line]) -> Vec<&str> {
        l.iter().map(|l| l.as_ref().map_or("-", |l| l.0)).collect()
    }

    #[test]
    fn what_is_in_it() {
        let url = |s: &str| Some(Url::parse(s).expect("url"));
        let page = |u| for_page(u, true, false, true);
        assert_eq!(names(&page(Under::default()))[..3], ["Vissza", "Előre", "Újratöltés"]);
        let l = page(Under { link: url("https://a.hu/"), selected: true, ..Default::default() });
        assert_eq!(names(&l)[3..], ["-", "Másolás", "-", "Vizsgálat"]);
        // A page must not lead the user to files or to pages of the browser.
        for bad in ["file:///etc/passwd", "fastshark://letoltesek", "javascript:1"] {
            let l = page(Under { link: url(bad), image: url(bad), ..Default::default() });
            assert_eq!(names(&l)[0], "Vissza");
        }
        let l = page(Under { film: true, ..Default::default() });
        assert_eq!(names(&l)[..3], ["Videó külön kis ablakban", "-", "Vissza"]);
        let l = page(Under { editable: true, ..Default::default() });
        assert!(!l[0].as_ref().expect("a line").2 && l[2].as_ref().expect("a line").2);
    }

    #[test]
    fn places() {
        let m = Menu { at: (790, 590), lines: for_tab(1, false, true, false, false), tab: 1 };
        let a = m.area((800, 600), 1.0);
        assert!(a.x1 <= 800 && a.y1 <= 600 && a.x0 >= 0 && a.y0 >= 0);
        assert_eq!(m.line_at((800, 600), 1.0, a.x0 + 5, a.y0 + 10), Some(0));
        assert_eq!(m.line_at((800, 600), 1.0, a.x0 + 5, a.y0 + 36), None);
        assert_eq!(m.line_at((800, 600), 1.0, 5, 5), None);
        assert_eq!(
            (m.step(None, 1), m.step(Some(0), 1), m.step(Some(2), 1), m.step(None, -1)),
            (Some(0), Some(2), Some(4), Some(4))
        );
        // Windows smaller than the menu.
        assert_eq!(m.area((10, 10), 2.0).x0, 0);
    }
}
