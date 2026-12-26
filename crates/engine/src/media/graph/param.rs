//! Numbers that change with time.

use super::{Block, QUANTUM};
use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub enum What {
    Set,
    Linear,
    Exponential,
    /// Comes nearer to the value all the time; this long until a third is left.
    Target(f64),
    /// All of these values in so many seconds.
    Curve(Vec<f32>, f64),
}

#[derive(Clone, Debug)]
pub struct Event {
    pub time: f64,
    pub value: f32,
    pub what: What,
}

/// An event that has begun, and the value there was before.
#[derive(Clone)]
struct Begun(Event, f32);

pub struct Param {
    /// The value while nothing is planned.
    base: f32,
    range: (f32, f32),
    /// Only one value for each block.
    pub slow: bool,
    now: Option<Begun>,
    later: VecDeque<Event>,
    /// Outputs of nodes that are added.
    pub inputs: Vec<(u32, usize)>,
    /// The value in the current block, and whether it stays the same in it.
    pub out: Block,
    pub steady: bool,
    /// The value without the inputs, for scripts.
    last: f32,
}

impl Event {
    /// The value it leads to, and when that is reached.
    fn end(&self) -> (f64, f32) {
        match &self.what {
            What::Curve(c, d) => (self.time + d, c.last().copied().unwrap_or(0.0)),
            _ => (self.time, self.value),
        }
    }
}

impl Param {
    pub fn new(base: f32, range: (f32, f32), slow: bool) -> Param {
        let (now, later, inputs) = (None, VecDeque::new(), Vec::new());
        Param { base, range, slow, now, later, inputs, out: [base; QUANTUM], steady: true, last: base }
    }

    pub fn value(&self) -> f32 {
        self.last
    }

    pub fn set(&mut self, v: f32, time: f64) {
        self.last = v;
        if self.now.is_none() && self.later.is_empty() {
            self.base = v;
        } else {
            self.plan(Event { time, value: v, what: What::Set }, time);
        }
    }

    /// Whether another event would lie within a curve, or a curve over events.
    pub fn collides(&self, e: &Event) -> bool {
        let end = |e: &Event| if let What::Curve(_, d) = e.what { e.time + d } else { e.time };
        let all = self.now.iter().map(|b| &b.0).chain(&self.later);
        let is_curve = |e: &Event| matches!(e.what, What::Curve(..));
        all.into_iter().any(|o| {
            is_curve(o) && e.time >= o.time && e.time < end(o) || is_curve(e) && o.time > e.time && o.time < end(e)
        })
    }

    pub fn plan(&mut self, e: Event, now: f64) {
        let e = Event { time: e.time.max(now), ..e };
        if self.now.is_none() && self.later.is_empty() && matches!(e.what, What::Linear | What::Exponential) {
            // A way needs a beginning.
            self.later.push_back(Event { time: now, value: self.base, what: What::Set });
        }
        let at = self.later.iter().position(|o| o.time > e.time).unwrap_or(self.later.len());
        self.later.insert(at, e);
    }

    /// Nothing that begins at this time or later happens.
    pub fn cancel(&mut self, from: f64) {
        self.later.retain(|e| e.time < from);
        if let Some(Begun(_, before)) = self.now.take_if(|b| b.0.time >= from) {
            self.base = before;
        }
    }

    /// The same, but the value stays what it is at that moment.
    pub fn hold(&mut self, time: f64) {
        let (mut now, mut later) = (self.now.clone(), self.later.clone());
        let v = loop {
            match later.front() {
                Some(e) if e.time <= time => {
                    let before = self.at(&now, later.front(), e.time);
                    now = later.pop_front().map(|e| Begun(e, before));
                }
                next => break self.at(&now, next, time),
            }
        };
        let ramp = later.front().filter(|e| matches!(e.what, What::Linear | What::Exponential)).cloned();
        self.later.retain(|e| e.time < time);
        match ramp {
            Some(r) => self.later.push_back(Event { time, value: v, ..r }),
            None => {
                if let Some(Begun(e, _)) = self.now.as_mut().filter(|_| self.later.is_empty())
                    && let What::Curve(c, d) = &mut e.what
                    && time < e.time + *d
                {
                    // Only the part until then.
                    let n = c.len() as f64 * (time - e.time) / *d;
                    c.truncate((n.ceil() as usize).max(1));
                    c.push(v);
                    *d = time - e.time;
                }
                self.later.push_back(Event { time, value: v, what: What::Set });
            }
        }
    }

    fn at(&self, now: &Option<Begun>, next: Option<&Event>, t: f64) -> f32 {
        let Some(Begun(e, before)) = now else { return self.base };
        let (from, start) = e.end();
        if let Some(n) = next
            && t >= from
            && !matches!(e.what, What::Target(_))
        {
            let part = if n.time > from { (t - from) / (n.time - from) } else { 1.0 };
            match n.what {
                What::Linear => return (f64::from(start) + f64::from(n.value - start) * part) as f32,
                What::Exponential if start * n.value > 0.0 => {
                    return (f64::from(start) * f64::from(n.value / start).powf(part)) as f32;
                }
                _ => {}
            }
        }
        match &e.what {
            What::Target(tau) => {
                let left = if *tau > 0.0 { (-(t - e.time) / tau).exp() } else { 0.0 };
                (f64::from(e.value) + f64::from(before - e.value) * left) as f32
            }
            What::Curve(c, d) if t < e.time + d => {
                let at = (c.len() - 1) as f64 * (t - e.time) / d;
                let i = at as usize;
                let (a, b) = (c[i], c.get(i + 1).copied().unwrap_or(c[i]));
                a + (b - a) * (at - i as f64) as f32
            }
            _ => start,
        }
    }

    fn go_to(&mut self, t: f64) -> f32 {
        while self.later.front().is_some_and(|e| e.time <= t) {
            let before = self.at(&self.now, self.later.front(), self.later[0].time);
            self.now = self.later.pop_front().map(|e| Begun(e, before));
        }
        self.at(&self.now, self.later.front(), t)
    }

    /// Values of a block that begins with this frame.
    pub fn fill(&mut self, frame: u64, rate: f64, added: Option<&Block>) {
        let time = |i: usize| (frame + i as u64) as f64 / rate;
        let until = time(QUANTUM);
        let plain = self.now.as_ref().is_none_or(|b| match b.0.what {
            What::Target(_) => false,
            _ => b.0.end().0 <= time(0),
        });
        let next = self.later.front();
        let calm = plain
            && next.is_none_or(|e| matches!(e.what, What::Set | What::Target(_) | What::Curve(..)) && e.time > until);
        self.steady = self.slow || calm && added.is_none();
        if self.steady {
            self.out = [self.go_to(time(0)); QUANTUM];
            self.last = self.out[0];
        } else {
            for i in 0..QUANTUM {
                self.out[i] = self.go_to(time(i));
            }
            self.last = self.out[QUANTUM - 1];
        }
        if let Some(a) = added {
            for (o, v) in self.out.iter_mut().zip(a) {
                *o += if self.slow { a[0] } else { *v };
            }
        }
        let (low, high) = self.range;
        self.out.iter_mut().for_each(|v| *v = if v.is_nan() { self.base } else { v.clamp(low, high) });
    }
}
