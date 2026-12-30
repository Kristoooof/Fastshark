//! From decoded sound to the loudspeaker: another rate, another speed, and all
//! films of the process mixed together. What is being heard is also the clock
//! that pictures follow.

use super::graph::Tap;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

pub type Frame = [f32; 2];

/// A loudspeaker as a ring of memory that somebody else empties.
pub trait Device: Send + Sync {
    /// Frames per second.
    fn rate(&self) -> u32;
    /// How many frames have been heard since the beginning.
    fn heard(&self) -> u64;
    /// Up to here frames have been taken; later ones may still change.
    fn taken(&self) -> u64;
    /// How many it takes at once.
    fn chunk(&self) -> u64 {
        0
    }
    fn write(&self, at: u64, frames: &[Frame]);
    fn is_gone(&self) -> bool;
}

pub trait Speaker: Send + Sync {
    /// `None` if there is nothing to listen with. Without a name it is
    /// whichever is usual.
    fn open(&self, device: &str) -> Option<Arc<dyn Device>>;
}

/// The name of a loudspeaker that nobody hears.
pub const NOWHERE: &str = "none";

/// Nobody hears anything, but time passes.
struct Silence(Instant);

impl Device for Silence {
    fn rate(&self) -> u32 {
        48_000
    }
    fn heard(&self) -> u64 {
        (self.0.elapsed().as_secs_f64() * 48_000.0) as u64
    }
    fn taken(&self) -> u64 {
        self.heard()
    }
    fn write(&self, _: u64, _: &[Frame]) {}
    fn is_gone(&self) -> bool {
        false
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where in the film some frames of the device come from.
struct Mark {
    at: u64,
    frames: u64,
    time: i64,
    speed: f64,
}

#[derive(Default)]
struct Queue {
    frames: VecDeque<Frame>,
    /// The time in the film of the first one.
    time: i64,
    speed: f64,
    volume: f32,
    running: bool,
    marks: VecDeque<Mark>,
    /// What was heard last, while there are no marks.
    last: Option<i64>,
    /// Volume of the last frame, to change it without a click.
    level: f32,
    /// Where a script wants to have it instead of the loudspeaker.
    tap: Option<Arc<Tap>>,
}

/// The sound of one film.
pub struct Voice {
    queue: Mutex<Queue>,
    mixer: Mutex<Arc<Mixer>>,
}

/// Frames that are written ahead.
const AHEAD: Duration = Duration::from_millis(90);
const PERIOD: Duration = Duration::from_millis(25);
/// The device is closed after so much silence, so the computer can sleep.
const IDLE: Duration = Duration::from_secs(3);

/// Makes sound only when it is needed.
pub trait Instrument: Send + Sync {
    /// Adds to the frames, unless it does not play now.
    fn play(&self, out: &mut [Frame], rate: u32) -> bool;
}

#[derive(Default)]
struct Room {
    /// With the tab that they belong to.
    voices: Vec<(u64, Weak<Voice>)>,
    instruments: Vec<(u64, Weak<dyn Instrument>)>,
    device: Option<Arc<dyn Device>>,
    /// The thread is there.
    working: bool,
}

/// Gets the sound of a tab, 48000 frames per second. Each loudspeaker has a
/// number and sends its part.
pub type Copier = Box<dyn Fn(u64, u32, &[Frame]) + Send + Sync>;

/// What the mixers of all loudspeakers have in common.
struct Common {
    speaker: Option<Box<dyn Speaker>>,
    copier: OnceLock<Copier>,
    /// Tabs whose sound somebody else gets as well.
    copied: Mutex<Vec<u64>>,
    /// By the name of the loudspeaker, but not the usual one.
    others: Mutex<HashMap<String, Weak<Mixer>>>,
    count: AtomicU32,
}

/// All sound for one loudspeaker.
pub struct Mixer {
    common: Arc<Common>,
    name: String,
    number: u32,
    room: Mutex<Room>,
    wake: Condvar,
    /// Of the device that was opened last.
    rate: AtomicU32,
}

impl Mixer {
    pub fn new(speaker: Option<Box<dyn Speaker>>) -> Arc<Mixer> {
        let (copier, copied) = (OnceLock::new(), Mutex::default());
        let common = Common { speaker, copier, copied, others: Mutex::default(), count: AtomicU32::new(1) };
        Mixer::of(Arc::new(common), String::new(), 0)
    }

    fn of(common: Arc<Common>, name: String, number: u32) -> Arc<Mixer> {
        let (room, wake, rate) = (Mutex::default(), Condvar::new(), AtomicU32::new(0));
        Arc::new(Mixer { common, name, number, room, wake, rate })
    }

    /// The one for another loudspeaker. Only the usual one is asked.
    pub fn on(self: &Arc<Self>, name: &str) -> Arc<Mixer> {
        if name.is_empty() {
            return self.clone();
        }
        let mut others = lock(&self.common.others);
        others.retain(|_, m| m.strong_count() > 0);
        if let Some(m) = others.get(name).and_then(Weak::upgrade) {
            return m;
        }
        let m = Mixer::of(self.common.clone(), name.into(), self.common.count.fetch_add(1, Ordering::Relaxed));
        others.insert(name.into(), Arc::downgrade(&m));
        m
    }

    pub fn voice(self: &Arc<Self>, tab: u64) -> Arc<Voice> {
        let queue = Queue { speed: 1.0, volume: 1.0, ..Queue::default() };
        let v = Arc::new(Voice { queue: Mutex::new(queue), mixer: Mutex::new(self.clone()) });
        lock(&self.room).voices.push((tab, Arc::downgrade(&v)));
        v
    }

    /// From now on this plays along whenever it runs.
    pub fn join(self: &Arc<Self>, tab: u64, i: Weak<dyn Instrument>) {
        lock(&self.room).instruments.push((tab, i));
    }

    pub fn leave(&self, i: &Weak<dyn Instrument>) {
        lock(&self.room).instruments.retain(|o| !o.1.ptr_eq(i));
    }

    /// Who gets the sound of tabs that others may hear.
    pub fn set_copier(&self, c: Copier) {
        let _ = self.common.copier.set(c);
    }

    /// From now on the sound of these tabs, and only of these, is copied.
    pub fn copy(&self, tabs: Vec<u64>) {
        *lock(&self.common.copied) = tabs;
    }

    /// Something may have begun to play.
    pub fn wake(self: &Arc<Self>) {
        self.work();
    }

    fn device(&self) -> Arc<dyn Device> {
        let mut room = lock(&self.room);
        if let Some(d) = room.device.as_ref().filter(|d| !d.is_gone()) {
            return d.clone();
        }
        drop(room);
        // Opening may take a while and asks another process.
        let speaker = self.common.speaker.as_ref().filter(|_| self.name != NOWHERE);
        let new = speaker.and_then(|s| s.open(&self.name)).unwrap_or_else(|| Arc::new(Silence(Instant::now())));
        self.rate.store(new.rate().clamp(8_000, 192_000), Ordering::Relaxed);
        room = lock(&self.room);
        room.device = Some(new.clone());
        new
    }

    /// Frames per second that voices have to deliver.
    pub fn rate(&self) -> u32 {
        // A film that stands still must not wake the device up. If it turns
        // out to have another rate, sound is prepared again.
        match self.rate.load(Ordering::Relaxed) {
            0 => 48_000,
            r => r,
        }
    }

    /// Starts the thread if there is something to hear.
    fn work(self: &Arc<Self>) {
        let mut room = lock(&self.room);
        if !std::mem::replace(&mut room.working, true) {
            let this = self.clone();
            let t = std::thread::Builder::new().name("sound".into()).stack_size(256 << 10);
            if t.spawn(move || this.mix()).is_err() {
                room.working = false;
            }
        }
        drop(room);
        self.wake.notify_all();
    }

    fn mix(self: Arc<Self>) {
        let mut out: Vec<Frame> = Vec::new();
        let (mut at, mut last) = (0u64, Instant::now());
        let mut known: Option<Arc<dyn Device>> = None;
        let mut rates: HashMap<u64, Resampler> = HashMap::new();
        loop {
            let d = self.device();
            if known.as_ref().is_none_or(|k| !Arc::ptr_eq(k, &d)) {
                at = d.taken();
                if known.replace(d.clone()).is_some() {
                    // Its positions mean something else.
                    let room = lock(&self.room);
                    room.voices.iter().filter_map(|v| v.1.upgrade()).for_each(|v| v.forget_marks());
                    rates.clear();
                }
            }
            let taken = d.taken();
            let ahead = (AHEAD.as_secs_f64() * f64::from(d.rate())) as u64;
            let until = taken + ahead.max(3 * d.chunk()).min(16 << 10);
            at = at.max(taken);
            let instruments: Vec<_>;
            let copied: Vec<u64> = lock(&self.common.copied).clone();
            let voices: Vec<_> = {
                let mut room = lock(&self.room);
                room.instruments.retain(|v| v.1.strong_count() > 0);
                instruments = room.instruments.iter().filter_map(|(t, i)| Some((*t, i.upgrade()?))).collect();
                room.voices.retain(|v| v.1.strong_count() > 0);
                room.voices.iter().filter_map(|(t, v)| Some((*t, v.upgrade()?))).collect()
            };
            out.clear();
            out.resize(until.saturating_sub(at) as usize, [0.0; 2]);
            // What others may hear is mixed apart from the rest.
            let mut parts: Vec<(u64, Vec<Frame>)> = copied.iter().map(|t| (*t, vec![[0.0; 2]; out.len()])).collect();
            let place = |tab: u64| parts.iter().position(|p| p.0 == tab);
            let places: Vec<_> = voices.iter().map(|v| v.0).chain(instruments.iter().map(|i| i.0)).map(place).collect();
            let mut any = false;
            for (n, place) in places.into_iter().enumerate() {
                let to = place.map_or(&mut out, |p| &mut parts[p].1);
                any |= match voices.get(n) {
                    Some((_, v)) => v.add(at, to, d.rate()),
                    None => instruments[n - voices.len()].1.play(to, d.rate()),
                };
            }
            if any {
                last = Instant::now();
            }
            rates.retain(|t, _| copied.contains(t));
            for (tab, part) in &parts {
                out.iter_mut().zip(part).for_each(|(o, f)| *o = [o[0] + f[0], o[1] + f[1]]);
                if let Some(tell) = self.common.copier.get() {
                    let mut copy = Vec::new();
                    rates.entry(*tab).or_insert_with(|| Resampler::new(d.rate(), 48_000)).push(part, &mut copy);
                    tell(*tab, self.number, &copy);
                }
            }
            for f in &mut out {
                *f = f.map(soft);
            }
            d.write(at, &out);
            at = until.max(at);
            drop((voices, instruments));
            let mut room = lock(&self.room);
            if last.elapsed() > IDLE {
                (room.working, room.device) = (false, None);
                return;
            }
            // New sound must not wait for the next round.
            room = self.wake.wait_timeout(room, PERIOD).unwrap_or_else(PoisonError::into_inner).0;
            drop(room);
        }
    }
}

/// Several loud films together stay below the limit.
fn soft(v: f32) -> f32 {
    if v.abs() <= 0.9 { v } else { v.signum() * (0.9 + 0.1 * ((v.abs() - 0.9) * 10.0).tanh()) }
}

impl Voice {
    /// Mixes what is due into the frames that begin at `at` of the device.
    fn add(&self, at: u64, out: &mut [Frame], rate: u32) -> bool {
        let mut q = lock(&self.queue);
        let q = &mut *q;
        let goal = if q.running { q.volume } else { 0.0 };
        if !q.running {
            q.level = 0.0;
            return false;
        }
        let n = out.len().min(q.frames.len());
        if n > 0 {
            q.marks.push_back(Mark { at, frames: n as u64, time: q.time, speed: q.speed });
            while q.marks.len() > 64 {
                q.marks.pop_front();
            }
            let sound = q.frames.drain(..n).map(|f| {
                q.level += (goal - q.level).clamp(-0.002, 0.002);
                f.map(|v| v * q.level)
            });
            match &q.tap {
                Some(t) => t.push(sound),
                None => out.iter_mut().zip(sound).for_each(|(o, f)| *o = [o[0] + f[0], o[1] + f[1]]),
            }
            q.time += (n as f64 * q.speed * 1e6 / f64::from(rate)) as i64;
        }
        true
    }

    /// Adds sound at the end.
    pub fn push(&self, frames: &[Frame]) {
        let mut q = lock(&self.queue);
        q.frames.extend(frames);
        let running = q.running;
        drop(q);
        if running {
            self.mixer().work();
        }
    }

    /// Begins anew at another place of the film.
    pub fn restart(&self, time: i64, speed: f64) {
        let mut q = lock(&self.queue);
        q.frames.clear();
        q.marks.clear();
        q.last = None;
        (q.time, q.speed) = (time, speed);
    }

    fn mixer(&self) -> Arc<Mixer> {
        lock(&self.mixer).clone()
    }

    /// See [`Mixer::rate`].
    pub fn rate(&self) -> u32 {
        self.mixer().rate()
    }

    /// From now on another loudspeaker plays this.
    pub fn move_to(self: &Arc<Self>, to: &Arc<Mixer>) {
        let from = std::mem::replace(&mut *lock(&self.mixer), to.clone());
        if Arc::ptr_eq(&from, to) {
            return;
        }
        let mut all = lock(&from.room);
        let at = all.voices.iter().position(|v| v.1.as_ptr() == Arc::as_ptr(self));
        let entry = at.map(|i| all.voices.swap_remove(i));
        drop(all);
        self.forget_marks();
        lock(&to.room).voices.extend(entry);
        if lock(&self.queue).running {
            to.work();
        }
    }

    fn forget_marks(&self) {
        let mut q = lock(&self.queue);
        if !q.marks.is_empty() {
            q.last = Some(q.time);
            q.marks.clear();
        }
    }

    pub fn run(&self, on: bool) {
        lock(&self.queue).running = on;
        if on {
            self.mixer().work();
        }
    }

    pub fn set_tap(&self, t: Arc<Tap>) {
        lock(&self.queue).tap = Some(t);
    }

    pub fn set_volume(&self, v: f32) {
        // Loudness is felt rather in powers than in steps, but pages expect this.
        lock(&self.queue).volume = v.clamp(0.0, 1.0);
    }

    /// The moment of the film after everything that has been mixed already.
    pub fn mixed(&self) -> i64 {
        lock(&self.queue).time
    }

    /// Frames that wait to be mixed.
    pub fn waiting(&self) -> usize {
        lock(&self.queue).frames.len()
    }

    /// The moment of the film that is heard now. `None` before the first sound.
    pub fn time(&self) -> Option<i64> {
        let d = lock(&self.mixer().room).device.clone()?;
        let (heard, rate) = (d.heard(), f64::from(d.rate()));
        let q = lock(&self.queue);
        let Some(m) = q.marks.iter().rev().find(|m| m.at <= heard).or(q.marks.front()) else { return q.last };
        let passed = heard.saturating_sub(m.at).min(m.frames);
        Some(m.time + (passed as f64 * m.speed * 1e6 / rate) as i64)
    }
}

// ---- Another rate ----

const TAPS: usize = 24;
const PHASES: usize = 128;

/// Turns sound of one rate into another.
pub struct Resampler {
    from: u32,
    to: u32,
    /// Weights of the neighbours for each place between two frames.
    table: Vec<[f32; TAPS]>,
    rest: Vec<Frame>,
    /// Place of the next frame, in source frames after the start of `rest`.
    at: f64,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Resampler {
        let cut = (f64::from(to) / f64::from(from.max(1))).min(1.0) * 0.96;
        let weight = |x: f64| {
            let half = TAPS as f64 / 2.0;
            if x.abs() >= half {
                return 0.0;
            }
            let sinc = |x: f64| {
                if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) }
            };
            let window = 0.42
                + 0.5 * (std::f64::consts::PI * x / half).cos()
                + 0.08 * (2.0 * std::f64::consts::PI * x / half).cos();
            cut * sinc(x * cut) * window
        };
        let row = |p: usize| {
            let part = p as f64 / PHASES as f64;
            let all: [f64; TAPS] = std::array::from_fn(|i| weight(i as f64 - (TAPS / 2 - 1) as f64 - part));
            let sum: f64 = all.iter().sum();
            all.map(|w| (w / sum) as f32)
        };
        let table = if from == to { Vec::new() } else { (0..=PHASES).map(row).collect() };
        // Silence before the first frame.
        Resampler { from, to, table, rest: vec![[0.0; 2]; TAPS / 2 - 1], at: 0.0 }
    }

    pub fn push(&mut self, input: &[Frame], out: &mut Vec<Frame>) {
        if self.table.is_empty() {
            out.extend_from_slice(input);
            return;
        }
        self.rest.extend_from_slice(input);
        let step = f64::from(self.from) / f64::from(self.to);
        while self.at as usize + TAPS < self.rest.len() {
            let i = self.at as usize;
            let row = &self.table[((self.at - i as f64) * PHASES as f64).round() as usize];
            let mut sum = [0.0; 2];
            for (f, w) in self.rest[i..i + TAPS].iter().zip(row) {
                sum = [sum[0] + f[0] * w, sum[1] + f[1] * w];
            }
            out.push(sum);
            self.at += step;
        }
        let done = (self.at as usize).min(self.rest.len());
        self.rest.drain(..done);
        self.at -= done as f64;
    }
}

// ---- Another speed ----

/// Plays faster or slower without changing how high voices are: pieces are
/// put together where they fit best.
pub struct Stretcher {
    speed: f64,
    piece: usize,
    search: usize,
    input: Vec<Frame>,
    /// Where the next piece would begin, in frames of `input`.
    at: f64,
    /// The end of the last piece, to be mixed with the next.
    tail: Vec<Frame>,
}

impl Stretcher {
    pub fn new(speed: f64, rate: u32) -> Stretcher {
        let piece = (rate / 50) as usize;
        Stretcher { speed, piece, search: piece / 2, input: Vec::new(), at: 0.0, tail: Vec::new() }
    }

    pub fn push(&mut self, new: &[Frame], out: &mut Vec<Frame>) {
        if (self.speed - 1.0).abs() < 1e-3 {
            out.extend_from_slice(new);
            return;
        }
        self.input.extend_from_slice(new);
        let n = self.piece;
        while self.at as usize + self.search + 2 * n < self.input.len() {
            let from = self.at as usize;
            let best = if self.tail.is_empty() { 0 } else { self.best(from) };
            let piece = &self.input[from + best..from + best + 2 * n];
            if self.tail.is_empty() {
                out.extend_from_slice(&piece[..n]);
            } else {
                for (i, (a, b)) in self.tail.iter().zip(piece).enumerate() {
                    let k = i as f32 / n as f32;
                    out.push([a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]);
                }
            }
            self.tail = piece[n..].to_vec();
            self.at += n as f64 * self.speed;
        }
        let done = (self.at as usize).min(self.input.len());
        self.input.drain(..done);
        self.at -= done as f64;
    }

    /// How much later the input looks most like the end of the last piece.
    fn best(&self, from: usize) -> usize {
        let like = |shift: usize| {
            let (mut sum, mut power) = (0.0f32, 1e-6f32);
            for (a, b) in self.tail.iter().zip(&self.input[from + shift..]).step_by(4) {
                sum += a[0] * b[0] + a[1] * b[1];
                power += b[0] * b[0] + b[1] * b[1];
            }
            sum / power.sqrt()
        };
        let coarse = (0..self.search).step_by(8).max_by(|a, b| like(*a).total_cmp(&like(*b))).unwrap_or(0);
        let near = coarse.saturating_sub(7)..(coarse + 8).min(self.search);
        near.max_by(|a, b| like(*a).total_cmp(&like(*b))).unwrap_or(coarse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    fn sine(rate: u32, hertz: f32, n: usize) -> Vec<Frame> {
        (0..n).map(|i| (i as f32 * hertz / rate as f32 * std::f32::consts::TAU).sin()).map(|v| [v, -v]).collect()
    }

    /// How often the wave goes up through zero.
    fn waves(f: &[Frame]) -> usize {
        f.windows(2).filter(|w| w[0][0] < 0.0 && w[1][0] >= 0.0).count()
    }

    #[test]
    fn another_rate_sounds_the_same() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        sine(44_100, 1000.0, 44_100).chunks(1024).for_each(|c| r.push(c, &mut out));
        assert!((47_900..=48_000).contains(&out.len()), "{}", out.len());
        assert!((995..=1001).contains(&waves(&out)));
        let want = sine(48_000, 1000.0, 48_000);
        let worst = out[2000..40_000].iter().zip(&want[2000..]).map(|(a, b)| (a[0] - b[0]).abs()).fold(0.0, f32::max);
        assert!(worst < 0.01, "{worst}");
    }

    #[test]
    fn another_speed_keeps_the_pitch() {
        for speed in [0.5, 1.5, 2.0] {
            let mut s = Stretcher::new(speed, 48_000);
            let mut out = Vec::new();
            sine(48_000, 440.0, 96_000).chunks(960).for_each(|c| s.push(c, &mut out));
            let seconds = out.len() as f64 / 48_000.0;
            // The last pieces of the input wait for more.
            assert!((seconds - 2.0 / speed).abs() < 0.06 / speed, "{speed}: {seconds}");
            let pitch = waves(&out) as f64 / seconds;
            assert!((pitch - 440.0).abs() < 6.0, "{speed}: {pitch}");
        }
    }

    struct Tape(AtomicU64, Mutex<Vec<Frame>>);

    impl Device for Arc<Tape> {
        fn rate(&self) -> u32 {
            48_000
        }
        fn heard(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
        fn taken(&self) -> u64 {
            self.heard()
        }
        fn write(&self, at: u64, frames: &[Frame]) {
            let mut all = lock(&self.1);
            all.resize(at as usize + frames.len(), [0.0; 2]);
            all[at as usize..].copy_from_slice(frames);
        }
        fn is_gone(&self) -> bool {
            false
        }
    }

    struct Shop(Arc<Tape>);

    impl Speaker for Shop {
        fn open(&self, _: &str) -> Option<Arc<dyn Device>> {
            Some(Arc::new(self.0.clone()))
        }
    }

    /// Two loudspeakers.
    struct Two([Arc<Tape>; 2]);

    impl Speaker for Two {
        fn open(&self, device: &str) -> Option<Arc<dyn Device>> {
            Some(Arc::new(self.0[usize::from(device == "other")].clone()))
        }
    }

    #[test]
    fn another_loudspeaker() {
        let tapes = [0; 2].map(|_| Arc::new(Tape(AtomicU64::new(0), Mutex::default())));
        let m = Mixer::new(Some(Box::new(Two(tapes.clone()))));
        let (a, b) = (m.voice(1), m.voice(1));
        for v in [&a, &b] {
            v.restart(0, 1.0);
            v.push(&[[0.25, 0.25]; 96_000]);
        }
        let other = m.on("other");
        assert!(Arc::ptr_eq(&other, &m.on("other")) && Arc::ptr_eq(&m, &m.on("")));
        a.move_to(&other);
        a.run(true);
        b.run(true);
        std::thread::sleep(Duration::from_millis(100));
        let at = |n: usize, i: usize| lock(&tapes[n].1)[i][0];
        assert_eq!((at(0, 2300), at(1, 2300)), (0.25, 0.25));
        // Back while it plays: the clock goes on, and now both are heard.
        a.move_to(&m);
        tapes.iter().for_each(|t| t.0.store(4000, Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!((at(0, 8000), at(1, 8000)), (0.5, 0.0));
        assert!(a.time().is_some());
        // Nobody hears this one.
        let quiet = m.on(NOWHERE);
        b.move_to(&quiet);
        std::thread::sleep(Duration::from_millis(50));
        assert!(b.time().is_some_and(|t| t > 0));
    }

    #[test]
    fn what_is_heard_is_the_clock() {
        let tape = Arc::new(Tape(AtomicU64::new(0), Mutex::default()));
        let m = Mixer::new(Some(Box::new(Shop(tape.clone()))));
        let (a, b) = (m.voice(1), m.voice(2));
        a.restart(5_000_000, 1.0);
        a.push(&[[0.25, 0.5]; 48_000]);
        assert_eq!(a.time(), None);
        // Both begin at once. The tape stands still, so whoever came later
        // would find no room on it.
        lock(&a.queue).running = true;
        b.restart(0, 1.0);
        b.push(&[[0.25, 0.0]; 48_000]);
        b.run(true);
        let start = Instant::now();
        while a.time().is_none() || b.time().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        tape.0.store(2400, Ordering::SeqCst);
        assert_eq!(a.time(), Some(5_050_000));
        std::thread::sleep(Duration::from_millis(100));
        let all = lock(&tape.1);
        assert_eq!(all[2300], [0.5, 0.5]);
    }

    #[test]
    fn others_hear_one_tab_only() {
        let tape = Arc::new(Tape(AtomicU64::new(0), Mutex::default()));
        let m = Mixer::new(Some(Box::new(Shop(tape.clone()))));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let to = heard.clone();
        m.set_copier(Box::new(move |tab, _, f| lock(&to).push((tab, f.to_vec()))));
        m.copy(vec![7]);
        let (a, b) = (m.voice(7), m.voice(8));
        for (v, frame) in [(&a, [0.25, 0.5]), (&b, [0.125, 0.0])] {
            v.restart(0, 1.0);
            v.push(&[frame; 48_000]);
        }
        lock(&a.queue).running = true;
        b.run(true);
        std::thread::sleep(Duration::from_millis(100));
        // The loudspeaker gets both, the others only what they may have.
        assert_eq!(lock(&tape.1)[2300], [0.375, 0.5]);
        let all: Vec<Frame> =
            lock(&heard).drain(..).inspect(|(tab, _)| assert_eq!(*tab, 7)).flat_map(|h| h.1).collect();
        assert_eq!((all.len(), all[2300]), (lock(&tape.1).len(), [0.25, 0.5]));
        m.copy(Vec::new());
        std::thread::sleep(Duration::from_millis(60));
        lock(&heard).clear();
        tape.0.store(4000, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(60));
        assert!(lock(&heard).is_empty());
        assert_eq!(lock(&tape.1)[6000], [0.375, 0.5]);
    }

    #[test]
    fn blocks_of_a_graph_go_on() {
        use crate::media::graph::param::{Event, What};
        use crate::media::graph::{Graph, Live, OUTPUT};
        let live = Live::new(Graph::new(48_000.0, 2), |_, _| {});
        {
            let mut g = live.lock();
            // Louder by the same amount with each frame.
            let ramp = g.add("constant", 0, 0, 0.0).expect("node");
            let p = &mut g.node(ramp).expect("node").params[0];
            p.set(0.0, 0.0);
            p.plan(Event { time: 1.0, value: 1.0, what: What::Linear }, 0.0);
            g.connect(ramp, 0, OUTPUT, 0, false);
            g.start(ramp, 0.0, 0.0, None);
        }
        live.run(true);
        let mut all: Vec<Frame> = Vec::new();
        for n in [1200, 1, 127, 128, 129, 1222, 500] {
            let mut out = vec![[0.0; 2]; n];
            assert!(live.play(&mut out, 48_000));
            all.extend(out);
        }
        for (i, f) in all.iter().enumerate() {
            assert!((f[0] - i as f32 / 48_000.0).abs() < 1e-5, "{i}: {}", f[0]);
        }
    }

    #[test]
    fn scripts_play_along() {
        use crate::media::graph::{Graph, Kind, LISTENER, Live, OUTPUT};
        let tape = Arc::new(Tape(AtomicU64::new(0), Mutex::default()));
        let m = Mixer::new(Some(Box::new(Shop(tape.clone()))));
        let live = Arc::new(Live::new(Graph::new(48_000.0, 2), |_, _| {}));
        let (tap, film) = {
            let mut g = live.lock();
            let tone = g.add("constant", 0, 0, 0.0).expect("node");
            let film = g.add("film", 0, 0, 0.0).expect("node");
            g.node(tone).expect("node").params[0].set(0.25, 0.0);
            g.connect(tone, 0, OUTPUT, 0, false);
            g.connect(film, 0, OUTPUT, 0, false);
            g.start(tone, 0.0, 0.0, None);
            assert!(tone > LISTENER);
            let Some(Kind::Film(t)) = g.node(film).map(|n| &n.kind) else { panic!("no film") };
            (t.clone(), film)
        };
        let weak = Arc::downgrade(&live);
        m.join(0, weak);
        // The sound of a film goes through the graph, and only there.
        let v = m.voice(0);
        v.set_tap(tap);
        v.restart(0, 1.0);
        v.push(&[[0.5, 0.125]; 48_000]);
        live.run(true);
        v.run(true);
        let start = Instant::now();
        while live.lock().frame < 3000 {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(lock(&tape.1)[2300], [0.75, 0.375]);
        live.lock().disconnect(film, None, None, None, false);
        live.run(false);
        drop(live);
    }
}
