//! A tab that a page may show to others, for example in a call. The window has
//! its pictures already; they only have to be made ready for the site.

use crate::capture::{MAX_LATE, Running};
use crate::proto::{Held, ToSite};
use crate::sites::Site;
use crate::wire::Blob;
use fastshark_engine::capture::Eye;
use fastshark_engine::media::encode::Planes;
use fastshark_engine::rtc::picture::smaller;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

/// What pages are told instead of the title. Scripts know this word.
const NAME: &str = "Lap";

struct Shot {
    pixels: Vec<u32>,
    width: usize,
    height: usize,
}

pub struct Share {
    /// The process that sees it, and its number for that.
    site: Weak<Site>,
    id: u64,
    /// The tab that is seen.
    pub tab: u64,
    /// Until the page or the user has enough of it.
    on: Arc<AtomicBool>,
    shots: Sender<Shot>,
    /// Room for the next picture, unless the last one is still being worked on.
    spare: Arc<Mutex<Option<Vec<u32>>>>,
    pause: Duration,
    next: Instant,
    /// The tab looks different than in the last picture.
    news: bool,
}

impl Share {
    /// The user has allowed it.
    pub fn new(site: &Arc<Site>, id: u64, tab: u64, eye: &Eye) -> Share {
        let on = Arc::new(AtomicBool::new(true));
        site.holds().insert(id, Running::seeing(on.clone()));
        site.send(ToSite::Grab { id, event: Held::Allowed(None, Some(NAME.into())) });
        let (shots, jobs) = channel();
        let spare = Arc::new(Mutex::new(Some(Vec::new())));
        let (to, most, back) = (Arc::downgrade(site), (eye.width, eye.height), spare.clone());
        let run = move || pass_on(&to, id, most, &jobs, &back);
        let _ = std::thread::Builder::new().name("share".into()).stack_size(1 << 20).spawn(run);
        let pause = Duration::from_secs(1) / eye.rate.clamp(1, 30);
        Share { site: Arc::downgrade(site), id, tab, on, shots, spare, pause, next: Instant::now(), news: true }
    }

    pub fn is_over(&self) -> bool {
        !self.on.load(Ordering::Relaxed)
    }

    /// The tab is gone, or the user does not want it any more.
    pub fn stop(&self) {
        if let Some(s) = self.site.upgrade().filter(|_| !self.is_over()) {
            s.send(ToSite::Grab { id: self.id, event: Held::Ended(true) });
            s.release(self.id);
        }
    }

    pub fn changed(&mut self) {
        self.news = true;
    }

    /// Takes a picture if it is time for one: `draw` fills it and says how large
    /// it is. Returns when to come again.
    pub fn work(&mut self, draw: impl FnOnce(&mut Vec<u32>) -> Option<(usize, usize)>) -> Option<Instant> {
        if !self.news {
            return None;
        }
        let now = Instant::now();
        if now < self.next {
            return Some(self.next);
        }
        let room = self.spare.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(mut pixels) = room else { return Some(now + Duration::from_millis(5)) };
        match draw(&mut pixels) {
            Some((width, height)) => {
                (self.news, self.next) = (false, now + self.pause);
                let _ = self.shots.send(Shot { pixels, width, height });
                None
            }
            // It has not drawn itself yet, and will tell.
            None => {
                *self.spare.lock().unwrap_or_else(PoisonError::into_inner) = Some(pixels);
                None
            }
        }
    }
}

fn pass_on(site: &Weak<Site>, id: u64, most: (u32, u32), jobs: &Receiver<Shot>, spare: &Mutex<Option<Vec<u32>>>) {
    for s in jobs {
        let planes = Planes::from_pixels(&s.pixels, s.width, s.height).and_then(|p| fitting(p, most));
        *spare.lock().unwrap_or_else(PoisonError::into_inner) = Some(s.pixels);
        let Some(site) = site.upgrade() else { return };
        let Some(p) = planes else { continue };
        let (w, h, size) = (p.width as u32, p.height as u32, p.data.len());
        site.send_late(size, MAX_LATE, ToSite::Grab { id, event: Held::Picture(w, h, Blob(p.data)) });
    }
}

/// As large as the page wants it at most, with an even number of rows.
fn fitting(p: Planes, most: (u32, u32)) -> Option<Planes> {
    let k = (f64::from(most.0) / p.width as f64).min(f64::from(most.1) / p.height as f64).min(1.0);
    let part = |v: usize| (((v as f64 * k) as usize) & !1).max(2);
    let size = (part(p.width), part(p.height));
    if size == (p.width, p.height) { Some(p) } else { smaller(&p, size) }
}

/// Where the mouse is: a small arrow.
pub fn mark_mouse(pixels: &mut [u32], (w, h): (usize, usize), at: (i32, i32), scale: f32) {
    const ARROW: [&[u8]; 17] = [
        b"#",
        b"##",
        b"#.#",
        b"#..#",
        b"#...#",
        b"#....#",
        b"#.....#",
        b"#......#",
        b"#.......#",
        b"#........#",
        b"#.....#####",
        b"#..#..#",
        b"#.# #..#",
        b"##  #..#",
        b"#    #..#",
        b"     #..#",
        b"      ##",
    ];
    let k = scale.clamp(1.0, 4.0);
    for y in 0..(ARROW.len() as f32 * k) as i32 {
        let row = ARROW[((y as f32 / k) as usize).min(ARROW.len() - 1)];
        for x in 0..(row.len() as f32 * k) as i32 {
            let color = match row[((x as f32 / k) as usize).min(row.len() - 1)] {
                b'#' => 0xFF00_0000,
                b'.' => 0xFFFF_FFFF,
                _ => continue,
            };
            let (x, y) = (at.0 + x, at.1 + y);
            if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                pixels[y as usize * w + x as usize] = color;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        for (size, most, fits) in [
            ((1001, 701), (1920, 1080), (1000, 700)),
            ((1000, 700), (1920, 1080), (1000, 700)),
            ((3000, 1000), (1500, 1500), (1500, 500)),
            ((1, 1), (16, 16), (2, 2)),
        ] {
            let pixels = vec![0xFF80_8080; size.0 * size.1];
            let p = Planes::from_pixels(&pixels, size.0, size.1).expect("planes");
            let p = fitting(p, most).expect("a picture");
            assert_eq!((p.width, p.height, p.data.len()), (fits.0, fits.1, Planes::size(fits.0, fits.1)));
            assert!(p.data[0].abs_diff(126) < 3, "{}", p.data[0]);
        }
    }

    #[test]
    fn arrow_stays_inside() {
        let mut pixels = vec![0; 20 * 10];
        for at in [(-5, -5), (15, 5), (19, 9), (i32::MIN / 2, 4), (3, 400)] {
            mark_mouse(&mut pixels, (20, 10), at, 2.5);
        }
        assert!(pixels.contains(&0xFFFF_FFFF));
    }
}
