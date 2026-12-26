//! Scrolling with the wheel or the keyboard takes a moment, so that the eye
//! can follow. A step that comes meanwhile goes on without a jerk.

use fastshark_engine::dom::NodeId;
use std::time::{Duration, Instant};

/// Time between two pictures.
pub const STEP: Duration = Duration::from_millis(16);

type Place = (f32, f32);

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
