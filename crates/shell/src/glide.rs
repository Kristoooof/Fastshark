//! Scrolling with the wheel or the keyboard takes a moment, so that the eye
//! can follow. A step that comes meanwhile goes on without a jerk.

use fastshark_engine::dom::NodeId;
use std::time::{Duration, Instant};

/// Time between two pictures.
pub const STEP: Duration = Duration::from_millis(16);

/// How long it takes to turn a page, in seconds.
const PAGE: f32 = 0.28;

/// After such a time without a step, the next one is a new movement.
const PAUSE: Duration = Duration::from_millis(180);
/// A wheel that keeps turning turns one page after the other.
const NEXT: Duration = Duration::from_millis(800);
/// What fingers do on a pad counts as a new swipe after this time.
const SWIPE: Duration = Duration::from_millis(250);

type Place = (f32, f32);

/// One movement of the wheel, or one swipe on a pad with everything that
/// follows by itself. It turns one page at most.
pub struct Turn {
    pub node: NodeId,
    /// Where the box was at the start.
    pub from: Place,
    /// How far the movement has come.
    pub way: Place,
    last: Instant,
    /// When a page was turned, and into which direction.
    turned: Option<(Instant, Place)>,
    /// The smallest step since then: a pad runs out.
    low: f32,
}

impl Turn {
    /// The movement that a step belongs to. Returns nothing if the step only
    /// belongs to a page that has been turned already.
    pub fn step(old: Option<Turn>, node: NodeId, at: Place, by: Place, whole: bool, now: Instant) -> (Turn, bool) {
        let size = by.0.abs().max(by.1.abs());
        let since = |t: Instant| now.saturating_duration_since(t);
        let old = old.filter(|o| o.node == node && since(o.last) < PAUSE);
        let Some(o) = old else {
            return (Turn { node, from: at, way: by, last: now, turned: None, low: size }, true);
        };
        let Some((when, way)) = o.turned else {
            return (Turn { way: (o.way.0 + by.0, o.way.1 + by.1), last: now, ..o }, true);
        };
        let back = way.0 * by.0 + way.1 * by.1 < 0.0;
        let again = if whole { since(when) >= NEXT } else { since(when) >= SWIPE && size > o.low * 3.0 + 10.0 };
        if back || again {
            return (Turn { node, from: at, way: by, last: now, turned: None, low: size }, true);
        }
        (Turn { last: now, low: o.low.min(size), ..o }, false)
    }

    /// Whether it means the page by now that is so far away.
    pub fn is_page(&self, whole: bool, far: Place) -> bool {
        let is_enough = |way: f32, far: f32| far != 0.0 && way.abs() > far.abs() * 0.12;
        whole || is_enough(self.way.0, far.0) || is_enough(self.way.1, far.1)
    }

    /// The box whose page was turned, while the movement still goes on.
    pub fn holds(&self, now: Instant) -> Option<NodeId> {
        let goes_on = self.turned.is_some() && now.saturating_duration_since(self.last) < PAUSE;
        goes_on.then_some(self.node)
    }

    pub fn has_turned(&mut self, now: Instant) {
        (self.turned, self.low) = (Some((now, self.way)), f32::MAX);
    }
}

pub struct Glide {
    pub node: NodeId,
    pub to: Place,
    from: Place,
    /// Pixels per second at the start.
    speed: Place,
    start: Instant,
    /// How long it takes, in seconds.
    time: f32,
    /// Where it was put last. Elsewhere, somebody else has scrolled.
    pub last: Place,
    pub due: Instant,
}

/// A curve from `a` to `b` which starts with the speed `v` and ends in peace.
fn curve(a: f32, b: f32, v: f32, time: f32, p: f32) -> f32 {
    // With more speed than this it would go too far and come back.
    let way = b - a;
    let push = if way == 0.0 { 0.0 } else { (v * time / way).min(3.0) * way };
    let (p2, p3) = (p * p, p * p * p);
    a + way * (3.0 * p2 - 2.0 * p3) + push * (p3 - 2.0 * p2 + p)
}

fn slope(a: f32, b: f32, v: f32, time: f32, p: f32) -> f32 {
    const D: f32 = 0.01;
    let (from, to) = ((p - D).max(0.0), (p + D).min(1.0));
    (curve(a, b, v, time, to) - curve(a, b, v, time, from)) / ((to - from) * time)
}

impl Glide {
    /// `old` is what goes on at the moment, if it moves the same box.
    pub fn new(node: NodeId, from: Place, to: Place, old: Option<&Glide>, now: Instant) -> Glide {
        let far = (to.0 - from.0).abs().max((to.1 - from.1).abs());
        // Long ways are gone faster: 0.2 s for a step of the wheel, half of it
        // for five of them.
        let time = (0.2 - 0.1 * (far - 120.0) / 360.0).clamp(0.1, 0.2);
        // The first picture is a step ahead already. What moves goes on with
        // its own steps.
        let (start, due) = old.map_or((now - STEP, now), |o| (o.due - STEP, o.due));
        let speed = old.map_or((0.0, 0.0), |o| o.speed(start));
        Glide { node, to, from, speed, start, time, last: from, due }
    }

    fn part(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.start).as_secs_f32() / self.time).min(1.0)
    }

    fn speed(&self, now: Instant) -> Place {
        let p = self.part(now);
        let of = |a, b, v| if p < 1.0 { slope(a, b, v, self.time, p) } else { 0.0 };
        (of(self.from.0, self.to.0, self.speed.0), of(self.from.1, self.to.1, self.speed.1))
    }

    /// Turning a page is further than a step, and may take longer.
    pub fn page(self) -> Glide {
        Glide { time: PAGE, ..self }
    }

    /// The place now, and whether it has arrived.
    pub fn at(&self, now: Instant) -> (Place, bool) {
        let p = self.part(now);
        let of = |a, b, v| curve(a, b, v, self.time, p);
        let place = (of(self.from.0, self.to.0, self.speed.0), of(self.from.1, self.to.1, self.speed.1));
        if p < 1.0 { (place, false) } else { (self.to, true) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastshark_engine::dom::Document;

    fn places(g: &Glide, now: Instant, ms: u64) -> Vec<f32> {
        (0..=ms).map(|i| g.at(now + Duration::from_millis(i)).0.1).collect()
    }

    #[test]
    fn a_step_of_the_wheel() {
        let now = Instant::now();
        let g = Glide::new(Document::ROOT, (0.0, 0.0), (0.0, 100.0), None, now);
        let all = places(&g, now, 200);
        assert!(all[0] > 0.0, "it answers at once");
        assert!(all.windows(2).all(|w| w[0] <= w[1]), "never back");
        assert_eq!(g.at(now + Duration::from_millis(200)), ((0.0, 100.0), true));
    }

    /// Counts the pages for steps of a size at a time.
    fn pages(steps: &[(u64, f32)], whole: bool) -> i32 {
        let (start, mut turn, mut pages) = (Instant::now(), None, 0);
        for (ms, by) in steps {
            let now = start + Duration::from_millis(*ms);
            let (mut t, counts) = Turn::step(turn, Document::ROOT, (0.0, 0.0), (0.0, *by), whole, now);
            if counts && t.is_page(whole, (0.0, 700.0)) {
                pages += t.way.1.signum() as i32;
                t.has_turned(now);
            }
            turn = Some(t);
        }
        pages
    }

    #[test]
    fn one_page_at_a_time() {
        let wheel = |n: u64, gap: u64| (0..n).map(|i| (i * gap, 100.0)).collect::<Vec<_>>();
        assert_eq!(pages(&wheel(1, 0), true), 1);
        assert_eq!(pages(&wheel(12, 20), true), 1, "turned quickly");
        assert_eq!(pages(&wheel(5, 300), true), 5, "turned slowly");
        assert_eq!(pages(&wheel(30, 50), true), 2, "turned on and on");
        assert_eq!(pages(&[(0, 100.0), (60, -100.0)], true), 0, "and back");
        // A swipe that runs out for more than a second.
        let swipe = |at: u64| (0..90).map(move |i| (at + i * 14, 90.0 * 0.95f32.powi(i as i32))).collect::<Vec<_>>();
        assert_eq!(pages(&swipe(0), false), 1);
        let two: Vec<_> = swipe(0).into_iter().take(40).chain(swipe(560)).collect();
        assert_eq!(pages(&two, false), 2, "the second one comes while the first one runs out");
        assert_eq!(pages(&[(0, 2.0), (14, 3.0), (28, 2.0)], false), 0, "a finger that only rests there");
    }

    #[test]
    fn steps_flow_together() {
        let (now, ms) = (Instant::now(), Duration::from_millis);
        let mut g = Glide::new(Document::ROOT, (0.0, 0.0), (0.0, 100.0), None, now);
        let then = now + ms(80);
        g.due = then + STEP;
        let (at, before) = (g.at(then).0, g.speed(then).1);
        let mut next = Glide::new(Document::ROOT, at, (0.0, 200.0), Some(&g), then);
        assert!((next.at(then).0.1 - at.1).abs() < 0.01, "no jump");
        let after = next.speed(then).1;
        assert!((after - before).abs() < before * 0.1, "no jerk: {before} and {after}");
        let all = places(&next, then, 300);
        assert!(all.windows(2).all(|w| w[0] <= w[1]) && all[300] == 200.0);
        // Fast, and nearly there already: still not too far.
        next.due = then + ms(50) + STEP;
        let close = Glide::new(Document::ROOT, (0.0, 99.0), (0.0, 100.0), Some(&next), then + ms(50));
        assert!(places(&close, then + ms(50), 300).iter().all(|y| *y <= 100.0));
        // Back again.
        let back = Glide::new(Document::ROOT, at, (0.0, 0.0), Some(&g), then);
        assert!(places(&back, then, 300).iter().all(|y| (0.0..=100.0).contains(y)));
    }
}
