//! Sound that scripts make: the nodes of Web Audio, and how they hang
//! together. Everything happens in blocks of 128 frames.

pub mod effects;
mod fft;
pub mod param;

use super::sound::{Frame, Resampler};
use effects::{Analyser, Clip, Compressor, Echo, Filter, Wave};
use param::Param;
use std::collections::{HashMap, HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, SQRT_2};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

pub const QUANTUM: usize = 128;
pub type Block = [f32; QUANTUM];
const SILENCE: Block = [0.0; QUANTUM];

/// The sound of one block: some channels, or nothing at all.
#[derive(Clone, Default)]
pub struct Bus(Vec<Block>);

const HALF: f32 = SQRT_2 / 2.0;

impl Bus {
    /// Mixed to so many channels, the way loudspeakers want it or just by
    /// their numbers.
    fn mixed(&self, to: usize, plainly: bool) -> Vec<Block> {
        let from = &self.0;
        let part = |f: &dyn Fn(usize) -> f32| -> Block { std::array::from_fn(f) };
        if from.is_empty() || from.len() == to {
            return if from.is_empty() { vec![SILENCE; to] } else { from.clone() };
        }
        let c = |i: usize| &from[i];
        match (from.len(), to) {
            _ if plainly => {}
            (1, 2) => return vec![*c(0), *c(0)],
            (1, 4) => return vec![*c(0), *c(0), SILENCE, SILENCE],
            (1, 6) => return vec![SILENCE, SILENCE, *c(0), SILENCE, SILENCE, SILENCE],
            (2, 1) => return vec![part(&|i| 0.5 * (c(0)[i] + c(1)[i]))],
            (4, 1) => return vec![part(&|i| 0.25 * (c(0)[i] + c(1)[i] + c(2)[i] + c(3)[i]))],
            (6, 1) => {
                return vec![part(&|i| HALF * (c(0)[i] + c(1)[i]) + c(2)[i] + 0.5 * (c(4)[i] + c(5)[i]))];
            }
            (4, 2) => return [0, 1].map(|s| part(&|i| 0.5 * (c(s)[i] + c(s + 2)[i]))).to_vec(),
            (6, 2) => return [0, 1].map(|s| part(&|i| c(s)[i] + HALF * (c(2)[i] + c(s + 4)[i]))).to_vec(),
            (6, 4) => {
                let front = [0, 1].map(|s| part(&|i| c(s)[i] + HALF * c(2)[i]));
                return vec![front[0], front[1], *c(4), *c(5)];
            }
            (4, 6) => return vec![*c(0), *c(1), SILENCE, SILENCE, *c(2), *c(3)],
            _ => {}
        }
        let mut out = vec![SILENCE; to];
        out.iter_mut().zip(from).for_each(|(o, f)| *o = *f);
        out
    }

    fn add(&mut self, other: &[Block]) {
        if self.0.is_empty() {
            self.0 = other.to_vec();
            return;
        }
        for (a, b) in self.0.iter_mut().zip(other) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }
    }
}

/// When something begins and ends to sound.
#[derive(Clone, Copy)]
struct When {
    start: Option<f64>,
    stop: f64,
    ended: bool,
}

/// How a place in a room is heard.
pub struct Place {
    pub far: &'static str,
    pub reference: f64,
    pub most: f64,
    pub roll: f64,
    /// Inner and outer angle of the direction it speaks to, and how loud it
    /// is outside of that.
    pub cone: [f64; 3],
}

pub struct Playing {
    clip: Option<Arc<Clip>>,
    pub looped: bool,
    pub span: (f64, f64),
    offset: f64,
    duration: Option<f64>,
    /// In frames of the clip; `None` before it begins.
    at: Option<f64>,
    played: f64,
}

/// Work for a script: numbers of the node and the piece, when it will be
/// heard, and the sound.
pub struct Wish {
    pub node: u32,
    pub time: f64,
    pub sound: Vec<Vec<f32>>,
}

/// Sound of a film on its way through a page.
#[derive(Default)]
pub struct Tap {
    frames: Mutex<VecDeque<Frame>>,
    /// Somebody always takes all of it, and does not need any time to spare.
    whole: AtomicBool,
}

impl Tap {
    /// Everything that is there.
    pub fn take(&self) -> Vec<Frame> {
        self.whole.store(true, Ordering::Relaxed);
        lock(&self.frames).drain(..).collect()
    }

    pub fn push(&self, frames: impl Iterator<Item = Frame>) {
        // Blocks of the graph do not end where those of the speaker do.
        self.push_after(QUANTUM, 48_000, frames);
    }

    /// `lead`: frames of silence after a pause. More than `most` never wait.
    fn push_after(&self, lead: usize, most: usize, frames: impl Iterator<Item = Frame>) {
        let mut q = lock(&self.frames);
        if q.is_empty() && !self.whole.load(Ordering::Relaxed) {
            q.extend(std::iter::repeat_n([0.0; 2], lead));
        }
        q.extend(frames);
        // Nobody listens at the moment.
        let more = q.len().saturating_sub(most);
        q.drain(..more);
    }
}

/// One block for a script that works with sound in a thread of its own.
pub struct Piece {
    pub frame: u64,
    /// The channels of each input.
    pub inputs: Vec<Vec<Block>>,
    /// One value for all of the block, or one for each frame.
    pub params: Vec<Vec<f32>>,
    /// How many channels each output has.
    pub outputs: Vec<usize>,
}

/// Gives a piece to a script: the channels of each output, and whether there
/// is more to come without an input. Nothing if it has failed.
pub type Works = Box<dyn FnMut(Piece) -> Option<(Vec<Vec<Block>>, bool)> + Send>;

/// Takes sound out of a graph, to all that listen: each with its own rate.
pub struct Cable {
    rate: u32,
    /// See [`Tap::push_after`].
    lead: usize,
    most: usize,
    ears: Mutex<Vec<(Weak<Tap>, Resampler)>>,
}

impl Cable {
    pub fn new(rate: u32) -> Cable {
        Cable { rate, lead: QUANTUM, most: 48_000, ears: Mutex::default() }
    }

    /// For sound that comes in pieces, as from a microphone or a call.
    pub fn live(rate: u32) -> Cable {
        Cable { lead: rate as usize / 50, most: rate as usize / 5, ..Cable::new(rate) }
    }

    pub fn listen(&self, tap: &Arc<Tap>, rate: u32) {
        lock(&self.ears).push((Arc::downgrade(tap), Resampler::new(self.rate, rate)));
    }

    pub(crate) fn push(&self, sound: &[Frame]) {
        lock(&self.ears).retain_mut(|(tap, other)| {
            let Some(tap) = tap.upgrade() else { return false };
            let mut out = Vec::new();
            other.push(sound, &mut out);
            tap.push_after(self.lead, self.most, out.into_iter());
            true
        });
    }
}

pub enum Kind {
    Output,
    Gain,
    Delay {
        rings: Vec<Vec<f32>>,
        at: usize,
        longest: usize,
    },
    Tone(Arc<Wave>, f64),
    Constant,
    Clip(Box<Playing>),
    Filter(Filter, Vec<[f64; 4]>),
    Iir(Vec<f64>, Vec<f64>, Vec<Vec<f64>>),
    Shaper(Vec<f32>),
    Compressor(Box<Compressor>),
    Room(Option<Box<Echo>>, usize),
    Side,
    Place(Place),
    Analyser(Box<Analyser>),
    Split,
    Merge,
    Script {
        size: usize,
        heard: Vec<Vec<f32>>,
        ready: VecDeque<Vec<Vec<f32>>>,
        now: Vec<Vec<f32>>,
        at: usize,
    },
    Film(Arc<Tap>),
    /// Channels of the outputs, or none if there are as many as come in.
    Worklet(Vec<usize>, Option<Works>),
    Sink(Arc<Cable>),
}

pub struct Node {
    pub kind: Kind,
    pub params: Vec<Param>,
    /// For each input the outputs that lead there.
    inputs: Vec<Vec<(u32, usize)>>,
    out: Vec<Bus>,
    pub count: usize,
    pub mode: Mode,
    pub plainly: bool,
    when: When,
    /// No script knows it any more.
    lost: bool,
    /// Blocks since something came in.
    quiet: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Max,
    ClampedMax,
    Explicit,
}

pub struct Graph {
    pub rate: f32,
    pub frame: u64,
    nodes: HashMap<u32, Node>,
    next: u32,
    /// The order in which nodes are worked out; empty if it has to be found.
    order: Vec<u32>,
    ended: Vec<u32>,
    wishes: Vec<Wish>,
}

pub const OUTPUT: u32 = 0;
pub const LISTENER: u32 = 1;

const ANY: (f32, f32) = (f32::MIN, f32::MAX);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Graph {
    pub fn new(rate: f32, channels: usize) -> Graph {
        let mut g = Graph {
            rate,
            frame: 0,
            nodes: HashMap::new(),
            next: 0,
            order: Vec::new(),
            ended: Vec::new(),
            wishes: Vec::new(),
        };
        g.add("output", channels, 0, 0.0);
        g.add("listener", 0, 0, 0.0);
        g
    }

    pub fn time(&self) -> f64 {
        self.frame as f64 / f64::from(self.rate)
    }

    /// A new node; what the numbers mean depends on the kind.
    pub fn add(&mut self, kind: &str, a: usize, b: usize, c: f64) -> Option<u32> {
        let rate = self.rate;
        let nyquist = rate / 2.0;
        let p = |v: f32, low: f32, high: f32| Param::new(v, (low, high), false);
        let any = |v: f32| Param::new(v, ANY, false);
        let slow = |v: f32, low: f32, high: f32| Param::new(v, (low, high), true);
        let detune = || p(0.0, -153_600.0, 153_600.0);
        let (mut inputs, mut outputs, mut count, mut mode) = (1, 1, 2, Mode::Max);
        let mut plainly = false;
        let (kind, params) = match kind {
            "output" => {
                (count, mode, outputs) = (a, Mode::Explicit, 1);
                (Kind::Output, vec![])
            }
            "listener" => {
                (inputs, outputs) = (0, 0);
                (Kind::Gain, [0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0].map(any).into())
            }
            "gain" => (Kind::Gain, vec![any(1.0)]),
            "delay" => {
                let longest = (c * f64::from(rate)).ceil().clamp(0.0, 1e8) as usize + 2 * QUANTUM;
                (Kind::Delay { rings: Vec::new(), at: 0, longest }, vec![p(0.0, 0.0, c as f32)])
            }
            "oscillator" => {
                inputs = 0;
                (Kind::Tone(basic("sine", rate), 0.0), vec![p(440.0, -nyquist, nyquist), detune()])
            }
            "constant" => {
                inputs = 0;
                (Kind::Constant, vec![any(1.0)])
            }
            "clip" => {
                inputs = 0;
                let playing = Playing {
                    clip: None,
                    looped: false,
                    span: (0.0, 0.0),
                    offset: 0.0,
                    duration: None,
                    at: None,
                    played: 0.0,
                };
                (Kind::Clip(Box::new(playing)), vec![slow(1.0, f32::MIN, f32::MAX), slow(0.0, f32::MIN, f32::MAX)])
            }
            "filter" => {
                let all = vec![p(350.0, 0.0, nyquist), detune(), any(1.0), p(0.0, f32::MIN, 1541.0)];
                (Kind::Filter(Filter::Low, Vec::new()), all)
            }
            "iir" => (Kind::Iir(vec![1.0], vec![1.0], Vec::new()), vec![]),
            "shaper" => (Kind::Shaper(Vec::new()), vec![]),
            "compressor" => {
                mode = Mode::ClampedMax;
                let all = vec![
                    slow(-24.0, -100.0, 0.0),
                    slow(30.0, 0.0, 40.0),
                    slow(12.0, 1.0, 20.0),
                    slow(0.003, 0.0, 1.0),
                    slow(0.25, 0.0, 1.0),
                ];
                (Kind::Compressor(Box::new(Compressor::new(rate))), all)
            }
            "room" => {
                mode = Mode::ClampedMax;
                (Kind::Room(None, 0), vec![])
            }
            "side" => {
                mode = Mode::ClampedMax;
                (Kind::Side, vec![p(0.0, -1.0, 1.0)])
            }
            "place" => {
                mode = Mode::ClampedMax;
                let place =
                    Place { far: "inverse", reference: 1.0, most: 10_000.0, roll: 1.0, cone: [360.0, 360.0, 0.0] };
                (Kind::Place(place), [0.0, 0.0, 0.0, 1.0, 0.0, 0.0].map(any).into())
            }
            "analyser" => (Kind::Analyser(Box::default()), vec![]),
            "split" => {
                (outputs, count, mode, plainly) = (a, a, Mode::Explicit, true);
                (Kind::Split, vec![])
            }
            "merge" => {
                (inputs, count, mode) = (a, 1, Mode::Explicit);
                (Kind::Merge, vec![])
            }
            "script" => {
                (count, mode) = (a, Mode::Explicit);
                let size = c as usize;
                let silent = vec![vec![0.0; size]; b];
                (Kind::Script { size, heard: vec![Vec::new(); a], ready: VecDeque::new(), now: silent, at: 0 }, vec![])
            }
            "film" => {
                inputs = 0;
                (Kind::Film(Arc::default()), vec![])
            }
            "sink" => {
                (outputs, count, mode) = (0, 2, Mode::Explicit);
                (Kind::Sink(Arc::new(Cable::new(rate as u32))), vec![])
            }
            "worklet" => {
                (inputs, outputs) = (a, b);
                (Kind::Worklet(Vec::new(), None), vec![])
            }
            _ => return None,
        };
        let id = self.next;
        self.next += 1;
        let node = Node {
            kind,
            params,
            inputs: vec![Vec::new(); inputs],
            out: vec![Bus::default(); outputs],
            count,
            mode,
            plainly,
            when: When { start: None, stop: f64::INFINITY, ended: false },
            lost: false,
            quiet: 0,
        };
        self.nodes.insert(id, node);
        self.order.clear();
        Some(id)
    }

    pub fn node(&mut self, id: u32) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    /// `param` counts from zero; without one the sound goes to an input.
    pub fn connect(&mut self, from: u32, output: usize, to: u32, input: usize, param: bool) {
        let Some(n) = self.nodes.get_mut(&to) else { return };
        let place = if param { n.params.get_mut(input).map(|p| &mut p.inputs) } else { n.inputs.get_mut(input) };
        if let Some(l) = place.filter(|l| !l.contains(&(from, output))) {
            l.push((from, output));
        }
        self.order.clear();
    }

    /// Takes all connections away that fit; returns whether there were any.
    pub fn disconnect(
        &mut self,
        from: u32,
        output: Option<usize>,
        to: Option<u32>,
        input: Option<usize>,
        param: bool,
    ) -> bool {
        let mut found = false;
        for (id, n) in self.nodes.iter_mut().filter(|(id, _)| to.is_none_or(|t| t == **id)) {
            let _ = id;
            let mut leave = |l: &mut Vec<(u32, usize)>| {
                let before = l.len();
                l.retain(|(f, o)| *f != from || output.is_some_and(|w| w != *o));
                found |= l.len() != before;
            };
            let fits = |i: usize| input.is_none_or(|w| w == i);
            if !param {
                n.inputs.iter_mut().enumerate().filter(|(i, _)| fits(*i)).for_each(|(_, l)| leave(l));
            }
            if param || to.is_none() {
                n.params.iter_mut().enumerate().filter(|(i, _)| fits(*i)).for_each(|(_, p)| leave(&mut p.inputs));
            }
        }
        self.order.clear();
        found
    }

    pub fn start(&mut self, id: u32, when: f64, offset: f64, duration: Option<f64>) {
        let now = self.time();
        let Some(n) = self.nodes.get_mut(&id) else { return };
        n.when.start = Some(when.max(now));
        if let Kind::Clip(p) = &mut n.kind {
            (p.offset, p.duration) = (offset, duration);
        }
        self.order.clear();
    }

    pub fn stop(&mut self, id: u32, when: f64) {
        let now = self.time();
        if let Some(n) = self.nodes.get_mut(&id) {
            n.when.stop = when.max(now);
        }
    }

    /// No script can change it any more. It is let go once it is silent.
    pub fn lose(&mut self, id: u32) {
        if let Some(n) = self.nodes.get_mut(&id) {
            n.lost = true;
        }
    }

    /// Finds the order: whatever a node needs comes before it. Where that goes
    /// in a circle, what was heard in the block before has to do.
    fn sort(&mut self) {
        let mut ids: Vec<u32> = self.nodes.keys().copied().collect();
        ids.sort_unstable();
        let mut known = HashSet::new();
        for id in ids {
            // The nodes on the way, and what is left to look at of each.
            let mut way: Vec<(u32, Vec<u32>)> = Vec::new();
            let mut next = Some(id);
            loop {
                if let Some(id) = next.take()
                    && let Some(n) = self.nodes.get(&id)
                    && known.insert(id)
                {
                    let inputs = n.inputs.iter().flatten().chain(n.params.iter().flat_map(|p| &p.inputs));
                    let mut from: Vec<u32> = inputs.map(|i| i.0).collect();
                    from.reverse();
                    way.push((id, from));
                }
                let Some((id, left)) = way.last_mut() else { break };
                next = left.pop();
                if next.is_none() {
                    self.order.push(*id);
                    way.pop();
                }
            }
        }
    }

    fn sum(&self, from: &[(u32, usize)], count: usize, mode: Mode, plainly: bool) -> Bus {
        let of = |(id, o): &(u32, usize)| self.nodes.get(id).and_then(|n| n.out.get(*o)).filter(|b| !b.0.is_empty());
        let most = from.iter().filter_map(of).map(|b| b.0.len()).max().unwrap_or(0);
        let mut out = Bus::default();
        if most == 0 {
            return out;
        }
        let to = match mode {
            Mode::Max => most,
            Mode::ClampedMax => most.min(count),
            Mode::Explicit => count,
        };
        for b in from.iter().filter_map(of) {
            out.add(&b.mixed(to, plainly));
        }
        out
    }

    /// One block of everything.
    pub fn run(&mut self) -> Vec<Block> {
        if self.order.is_empty() {
            self.sort();
        }
        let order = std::mem::take(&mut self.order);
        let rate = f64::from(self.rate);
        let time = self.time();
        let ears: [f32; 9] =
            self.nodes.get(&LISTENER).map_or([0.0; 9], |n| std::array::from_fn(|i| n.params[i].out[0]));
        let mut over = Vec::new();
        for id in &order {
            let Some(mut n) = self.nodes.remove(id) else { continue };
            for p in &mut n.params {
                let added = self.sum(&p.inputs, 1, Mode::Explicit, false);
                p.fill(self.frame, rate, added.0.first());
            }
            // One that hears itself is not among the others right now.
            let own = |l: &[(u32, usize)]| l.iter().any(|i| i.0 == *id).then(|| n.out.clone());
            let own = n.inputs.first().and_then(|l| own(l));
            let mut sound: Vec<Bus> = n.inputs.iter().map(|l| self.sum(l, n.count, n.mode, n.plainly)).collect();
            if let (Some(own), Some(first)) = (own.and_then(|o| o.into_iter().next()), sound.first_mut()) {
                first.add(&own.0);
            }
            n.quiet = if sound.iter().all(|b| b.0.is_empty()) { n.quiet + 1 } else { 0 };
            let had = n.when.ended;
            n.work(*id, sound, self.rate, self.frame, time, &ears, &mut self.wishes);
            if n.when.ended && !had {
                self.ended.push(*id);
            }
            let is_source = n.inputs.is_empty();
            let is_done = if is_source {
                n.when.ended || n.when.start.is_none() && !matches!(n.kind, Kind::Film(_) | Kind::Worklet(..))
            } else {
                n.inputs.iter().all(Vec::is_empty) && n.quiet > n.tail(self.rate)
            };
            if n.when.ended || n.lost && is_done && *id > LISTENER {
                over.push(*id);
            }
            self.nodes.insert(*id, n);
        }
        self.order = order;
        for id in over {
            self.disconnect(id, None, None, None, false);
            if self.nodes.get(&id).is_some_and(|n| n.lost) {
                self.nodes.remove(&id);
            } else if let Some(n) = self.nodes.get_mut(&id) {
                n.out.iter_mut().for_each(|b| b.0.clear());
            }
        }
        self.frame += QUANTUM as u64;
        let Some(out) = self.nodes.get(&OUTPUT) else { return Vec::new() };
        out.out[0].mixed(out.count, false)
    }

    pub fn take_ended(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.ended)
    }

    pub fn take_wishes(&mut self) -> Vec<Wish> {
        std::mem::take(&mut self.wishes)
    }

    /// What a script has made for one of its nodes.
    pub fn answer(&mut self, id: u32, sound: Vec<Vec<f32>>) {
        if let Some(Node { kind: Kind::Script { ready, .. }, .. }) = self.nodes.get_mut(&id) {
            ready.push_back(sound);
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

pub fn basic(kind: &str, rate: f32) -> Arc<Wave> {
    // Always the same four, for one or two rates.
    static KNOWN: Mutex<Vec<(String, u32, Arc<Wave>)>> = Mutex::new(Vec::new());
    let mut all = lock(&KNOWN);
    if let Some(w) = all.iter().find(|w| w.0 == kind && w.1 == rate.to_bits()) {
        return w.2.clone();
    }
    let w = Arc::new(Wave::basic(kind, rate));
    if all.len() > 8 {
        all.remove(0);
    }
    all.push((kind.to_string(), rate.to_bits(), w.clone()));
    w
}

type V3 = [f64; 3];

fn dot(a: V3, b: V3) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: V3) -> V3 {
    let n = dot(a, a).sqrt();
    if n > 0.0 { a.map(|v| v / n) } else { [0.0; 3] }
}

impl Place {
    /// To which side it is heard, in degrees, and how loud.
    fn heard(&self, at: V3, looks: V3, ears: &[f32; 9]) -> (f64, f64) {
        let three = |i: usize| [ears[i], ears[i + 1], ears[i + 2]].map(f64::from);
        let (me, front, up) = (three(0), three(3), three(6));
        let way = [0, 1, 2].map(|i| at[i] - me[i]);
        let distance = dot(way, way).sqrt();
        let side = {
            let to = unit(way);
            let right = unit(cross(front, up));
            let ahead = unit(front);
            let above = cross(right, ahead);
            let high = dot(to, above);
            let flat = unit([0, 1, 2].map(|i| to[i] - high * above[i]));
            let mut angle = dot(flat, right).clamp(-1.0, 1.0).acos().to_degrees();
            if to == [0.0; 3] || right == [0.0; 3] || flat == [0.0; 3] {
                0.0
            } else {
                if dot(flat, ahead) < 0.0 {
                    angle = 360.0 - angle;
                }
                if (0.0..=270.0).contains(&angle) { 90.0 - angle } else { 450.0 - angle }
            }
        };
        let (near, most) = (self.reference, self.most);
        let far = match self.far {
            "linear" => {
                let (low, high) = (near.min(most), near.max(most));
                let roll = self.roll.clamp(0.0, 1.0);
                if low == high { 1.0 - roll } else { 1.0 - roll * (distance.clamp(low, high) - low) / (high - low) }
            }
            _ if near == 0.0 => 0.0,
            "exponential" => (distance.max(near) / near).powf(-self.roll),
            _ => near / (near + self.roll * (distance.max(near) - near)),
        };
        let [inner, outer, less] = self.cone;
        let cone = if looks == [0.0; 3] || inner == 360.0 && outer == 360.0 {
            1.0
        } else {
            let to_me = unit([0, 1, 2].map(|i| me[i] - at[i]));
            let angle = dot(to_me, unit(looks)).clamp(-1.0, 1.0).acos().to_degrees().abs();
            let (inner, outer) = (inner.abs() / 2.0, outer.abs() / 2.0);
            if angle <= inner {
                1.0
            } else if angle >= outer {
                less
            } else {
                let x = (angle - inner) / (outer - inner);
                1.0 - x + less * x
            }
        };
        (side, far * cone)
    }
}

impl Node {
    /// Blocks in which something may still come out after the last came in.
    fn tail(&self, rate: f32) -> usize {
        match &self.kind {
            Kind::Delay { longest, .. } => longest / QUANTUM + 1,
            Kind::Room(e, _) => e.as_ref().map_or(0, |e| e.blocks()) + 1,
            Kind::Filter(..) | Kind::Iir(..) => (rate as usize / QUANTUM) * 5,
            Kind::Compressor(_) => 10,
            Kind::Script { .. } | Kind::Worklet(..) | Kind::Sink(_) => usize::MAX - 1,
            _ => 1,
        }
    }

    fn take_in(&mut self, sound: &Bus) {
        let Kind::Delay { rings, at, longest } = &mut self.kind else { return };
        let size = longest.next_multiple_of(QUANTUM);
        while rings.len() < sound.0.len() {
            let same = rings.first().cloned();
            rings.push(same.unwrap_or_else(|| vec![0.0; size]));
        }
        for (i, r) in rings.iter_mut().enumerate() {
            let now = sound.0.get(i).or(sound.0.first()).unwrap_or(&SILENCE);
            r[*at..*at + QUANTUM].copy_from_slice(now);
        }
        *at = (*at + QUANTUM) % size;
    }

    /// What was heard some time ago.
    fn delayed(&self, rate: f32) -> Bus {
        let Kind::Delay { rings, at, longest } = &self.kind else { return Bus::default() };
        let size = longest.next_multiple_of(QUANTUM);
        let start = (*at + size - QUANTUM) % size;
        let time = &self.params[0].out;
        let one = |r: &Vec<f32>| -> Block {
            std::array::from_fn(|i| {
                let at = (start + i + size) as f64 - f64::from(time[i]) * f64::from(rate);
                let k = at.floor();
                let part = (at - k) as f32;
                let (a, b) = (r[k as usize % size], r[(k as usize + 1) % size]);
                if part == 0.0 { a } else { a + (b - a) * part }
            })
        };
        Bus(rings.iter().map(one).collect())
    }

    /// Which frames of the block sound; the time until the first one, too.
    fn sounding(&mut self, frame: u64, rate: f32) -> Option<(usize, usize)> {
        let start = self.when.start?;
        let place = |t: f64| {
            // Errors of the last digit do not make a frame.
            let f = t * f64::from(rate);
            let near = f.round();
            (if (f - near).abs() < 1e-4 { near } else { f.ceil() } - frame as f64).clamp(0.0, 1e18) as usize
        };
        let (from, to) = (place(start), if self.when.stop.is_finite() { place(self.when.stop) } else { usize::MAX });
        if to < QUANTUM || to <= from {
            self.when.ended |= to < QUANTUM;
        }
        (from < QUANTUM && from < to).then_some((from, to.min(QUANTUM)))
    }

    #[allow(clippy::too_many_arguments)]
    fn work(
        &mut self,
        id: u32,
        mut inputs: Vec<Bus>,
        rate: f32,
        frame: u64,
        time: f64,
        ears: &[f32; 9],
        wishes: &mut Vec<Wish>,
    ) {
        if self.when.ended {
            self.out.iter_mut().for_each(|b| b.0.clear());
            return;
        }
        let span = if self.inputs.is_empty() { self.sounding(frame, rate) } else { None };
        let sound = inputs.first_mut().map(std::mem::take).unwrap_or_default();
        let is_silent = sound.0.is_empty();
        let tail = self.quiet <= self.tail(rate);
        let params = &self.params;
        let steady = params.iter().all(|p| p.steady);
        let nyquist = f64::from(rate) / 2.0;
        let mut out = Bus::default();
        match &mut self.kind {
            Kind::Output => out = sound,
            Kind::Gain => {
                out = sound;
                if let Some(p) = params.first() {
                    for c in &mut out.0 {
                        c.iter_mut().zip(&p.out).for_each(|(v, g)| *v *= g);
                    }
                }
            }
            Kind::Delay { .. } => {
                if tail {
                    self.take_in(&sound);
                    out = self.delayed(rate);
                }
            }
            Kind::Tone(wave, turn) => {
                if let Some((from, to)) = span {
                    let mut b = SILENCE;
                    let (f, d) = (&params[0].out, &params[1].out);
                    let tone = |i: usize| (f[i] * 2f32.powf(d[i] / 1200.0)).clamp(-rate / 2.0, rate / 2.0);
                    let first = tone(0);
                    for (i, v) in b.iter_mut().enumerate().take(to).skip(from) {
                        let t = if steady { first } else { tone(i) };
                        *v = wave.at(*turn, t);
                        *turn = (*turn + f64::from(t) / f64::from(rate)).rem_euclid(1.0);
                    }
                    out.0.push(b);
                }
            }
            Kind::Constant => {
                if let Some((from, to)) = span {
                    let mut b = SILENCE;
                    b[from..to].copy_from_slice(&params[0].out[from..to]);
                    out.0.push(b);
                }
            }
            Kind::Clip(p) => {
                if let Some((from, to)) = span {
                    let speed = f64::from(params[0].out[0]) * 2f64.powf(f64::from(params[1].out[0]) / 1200.0);
                    let over;
                    (out, over) = p.play(from, to, speed, rate);
                    self.when.ended |= over;
                }
            }
            Kind::Filter(kind, states) => {
                if is_silent && !tail {
                    states.clear();
                } else {
                    out = if is_silent { Bus(vec![SILENCE; states.len()]) } else { sound };
                    states.resize(out.0.len().max(states.len()), [0.0; 4]);
                    let numbers = |i: usize| {
                        let v = |p: usize| f64::from(params[p].out[i]);
                        kind.numbers(v(0) * 2f64.powf(v(1) / 1200.0) / nyquist, v(2), v(3))
                    };
                    let all: Vec<[f64; 5]> = (0..if steady { 1 } else { QUANTUM }).map(numbers).collect();
                    for (c, s) in out.0.iter_mut().zip(states) {
                        let [mut x1, mut x2, mut y1, mut y2] = *s;
                        for (i, v) in c.iter_mut().enumerate() {
                            let [b0, b1, b2, a1, a2] = all[if steady { 0 } else { i }];
                            let x = f64::from(*v);
                            let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                            (x2, x1, y2, y1) = (x1, x, y1, y);
                            *v = y as f32;
                        }
                        // Numbers this small are slow, and nobody hears them.
                        *s = [x1, x2, y1, y2].map(|v| if v.is_finite() && v.abs() > 1e-30 { v } else { 0.0 });
                    }
                }
            }
            Kind::Iir(b, a, states) => {
                if !(is_silent && !tail) {
                    out = if is_silent { Bus(vec![SILENCE; states.len()]) } else { sound };
                    let n = a.len().max(b.len());
                    states.resize(out.0.len().max(states.len()), vec![0.0; n]);
                    let of = |l: &[f64], i: usize| l.get(i).copied().unwrap_or(0.0);
                    for (c, s) in out.0.iter_mut().zip(states) {
                        for v in c.iter_mut() {
                            let x = f64::from(*v);
                            let y = of(b, 0) * x + s[0];
                            for i in 1..n {
                                s[i - 1] = of(b, i) * x - of(a, i) * y + s[i];
                            }
                            *v = y as f32;
                        }
                        s.iter_mut().filter(|v| !v.is_finite() || v.abs() < 1e-30).for_each(|v| *v = 0.0);
                    }
                }
            }
            Kind::Shaper(curve) => {
                out = sound;
                if !curve.is_empty() {
                    if is_silent {
                        out.0.push(SILENCE);
                    }
                    let last = curve.len() - 1;
                    for v in out.0.iter_mut().flatten() {
                        let at = (0.5 * (*v + 1.0) * last as f32).clamp(0.0, last as f32);
                        let i = at as usize;
                        *v = curve[i] + (curve[(i + 1).min(last)] - curve[i]) * (at - i as f32);
                    }
                }
            }
            Kind::Compressor(c) => {
                if tail || c.reduction < -0.01 {
                    let count = sound.0.len().max(1);
                    let two = sound.mixed(2, false);
                    let mut two = [two[0], two[1]];
                    let v = |i: usize| params[i].out[0];
                    c.run(&mut two, [v(0), v(1), v(2)], v(3), v(4));
                    if tail {
                        out.0 = two[..count.min(2)].to_vec();
                    }
                }
            }
            Kind::Room(echo, _) => {
                if let Some(e) = echo.as_mut().filter(|_| tail) {
                    let sound = if is_silent { vec![SILENCE] } else { sound.0 };
                    out.0 = e.run(&sound);
                }
            }
            Kind::Side => {
                if !is_silent {
                    out.0 = vec![SILENCE; 2];
                    let pan = &params[0].out;
                    let one = sound.0.len() == 1;
                    for (i, &p) in pan.iter().enumerate() {
                        let x = if one {
                            (p + 1.0) / 2.0
                        } else if p <= 0.0 {
                            p + 1.0
                        } else {
                            p
                        };
                        let (right, left) = (x * FRAC_PI_2).sin_cos();
                        let (l, r) = (sound.0[0][i], sound.0[usize::from(!one)][i]);
                        (out.0[0][i], out.0[1][i]) = match (one, p <= 0.0) {
                            (true, _) => (l * left, l * right),
                            (_, true) => (l + r * left, r * right),
                            _ => (l * left, r + l * right),
                        };
                    }
                }
            }
            Kind::Place(place) => {
                if !is_silent {
                    out.0 = vec![SILENCE; 2];
                    let one = sound.0.len() == 1;
                    let mut known = (0.0, 0.0, 0.0);
                    for i in 0..QUANTUM {
                        if i == 0 || !steady {
                            let three = |k: usize| [0, 1, 2].map(|j| f64::from(params[k + j].out[i]));
                            let (side, loud) = place.heard(three(0), three(3), ears);
                            // What is behind sounds as if it were in front.
                            let side = side.clamp(-180.0, 180.0);
                            let side = if side < -90.0 {
                                -180.0 - side
                            } else if side > 90.0 {
                                180.0 - side
                            } else {
                                side
                            };
                            known.0 = match (one, side <= 0.0) {
                                (true, _) => (side + 90.0) / 180.0,
                                (_, true) => (side + 90.0) / 90.0,
                                _ => side / 90.0,
                            };
                            (known.1, known.2) = (side, loud);
                        }
                        let (x, side, loud) = known;
                        let (right, left) = (x as f32 * FRAC_PI_2).sin_cos();
                        let g = loud as f32;
                        let (l, r) = (sound.0[0][i] * g, sound.0[usize::from(!one)][i] * g);
                        (out.0[0][i], out.0[1][i]) = match (one, side <= 0.0) {
                            (true, _) => (l * left, l * right),
                            (_, true) => (l + r * left, r * right),
                            _ => (l * left, r + l * right),
                        };
                    }
                }
            }
            Kind::Analyser(a) => {
                a.hear(&sound.mixed(1, false)[0]);
                out = sound;
            }
            Kind::Split => {
                for (i, o) in self.out.iter_mut().enumerate() {
                    o.0.clear();
                    o.0.extend(sound.0.get(i));
                }
                return;
            }
            Kind::Merge => {
                inputs[0] = sound;
                if inputs.iter().any(|b| !b.0.is_empty()) {
                    out.0 = inputs.iter().map(|b| b.0.first().copied().unwrap_or(SILENCE)).collect();
                }
            }
            Kind::Script { size, heard, ready, now, at } => {
                let count = heard.len();
                for (h, s) in heard.iter_mut().zip(sound.mixed(count, false)) {
                    h.extend(s);
                }
                if *at >= *size {
                    *at = 0;
                    match ready.pop_front() {
                        Some(r) => *now = r,
                        None => now.iter_mut().for_each(|c| c.fill(0.0)),
                    }
                }
                let part = |c: &Vec<f32>| -> Block { std::array::from_fn(|i| c.get(*at + i).copied().unwrap_or(0.0)) };
                out.0 = now.iter().map(part).collect();
                *at += QUANTUM;
                if *at >= *size {
                    // What comes back is played after what is being played.
                    let sound = heard.iter_mut().map(std::mem::take).collect();
                    let time = time + (QUANTUM + *size) as f64 / f64::from(rate);
                    wishes.push(Wish { node: id, time, sound });
                }
            }
            Kind::Worklet(counts, works) => {
                self.out.iter_mut().for_each(|o| o.0.clear());
                let mut all = vec![sound.0];
                all.extend(inputs.into_iter().skip(1).map(|b| b.0));
                all.truncate(self.inputs.len());
                let is_silent = all.iter().all(Vec::is_empty);
                let outputs = match &counts[..] {
                    [] => vec![all.first().map_or(1, |c| c.len().max(1)); self.out.len()],
                    c => c.to_vec(),
                };
                let value = |p: &Param| if p.steady { vec![p.out[0]] } else { p.out.to_vec() };
                let piece = Piece { frame, inputs: all, params: self.params.iter().map(value).collect(), outputs };
                let Some(f) = works else { return };
                match f(piece) {
                    Some((sound, goes_on)) => {
                        for (o, s) in self.out.iter_mut().zip(sound) {
                            o.0 = s;
                        }
                        self.when.ended |= !goes_on && is_silent;
                    }
                    None => *works = None,
                }
                return;
            }
            Kind::Sink(cable) => {
                let two = sound.mixed(2, false);
                let frames: Vec<Frame> = (0..QUANTUM).map(|i| [two[0][i], two[1][i]]).collect();
                cable.push(&frames);
                return;
            }
            Kind::Film(tap) => {
                let mut q = lock(&tap.frames);
                if q.len() >= QUANTUM {
                    let mut two = [SILENCE; 2];
                    for (i, f) in q.drain(..QUANTUM).enumerate() {
                        (two[0][i], two[1][i]) = (f[0], f[1]);
                    }
                    out.0 = two.to_vec();
                }
            }
        }
        if let Some(o) = self.out.first_mut() {
            *o = out;
        }
    }

    pub fn analyser(&mut self) -> Option<&mut Analyser> {
        if let Kind::Analyser(a) = &mut self.kind { Some(a) } else { None }
    }
}

impl Playing {
    pub fn set(&mut self, clip: Option<Arc<Clip>>) {
        self.clip = clip;
    }

    /// Whether it is over then.
    fn play(&mut self, from: usize, to: usize, speed: f64, rate: f32) -> (Bus, bool) {
        let Some(clip) = &self.clip else { return (Bus::default(), false) };
        let length = clip.channels.first().map_or(0, Vec::len);
        let own = f64::from(clip.rate);
        let step = speed * own / f64::from(rate);
        let (mut low, mut high) = (0.0, length as f64);
        if self.looped && self.span.1 > self.span.0 {
            low = (self.span.0 * own).max(0.0);
            high = (self.span.1 * own).min(length as f64);
            if low >= high {
                (low, high) = (0.0, length as f64);
            }
        }
        let start = (self.offset * own).clamp(0.0, length as f64);
        let mut at = self.at.unwrap_or(if self.looped && start >= high { low } else { start });
        let limit = self.duration.map(|d| d * own);
        let mut out = Bus(vec![SILENCE; clip.channels.len()]);
        let mut over = length == 0;
        for i in from..to {
            if over || limit.is_some_and(|l| self.played >= l - 1e-6) {
                over = true;
                break;
            }
            if self.looped {
                if at >= high || at < low && step < 0.0 {
                    let size = high - low;
                    at = low + (at - low).rem_euclid(size);
                }
            } else if at >= length as f64 || at < 0.0 {
                over = true;
                break;
            }
            let k = at.floor();
            let part = (at - k) as f32;
            let k = k as usize;
            let next = if self.looped && (k + 1) as f64 >= high { low as usize } else { k + 1 };
            for (o, c) in out.0.iter_mut().zip(&clip.channels) {
                let a = c[k.min(length - 1)];
                o[i] = if part == 0.0 { a } else { a + (c.get(next).copied().unwrap_or(a) - a) * part };
            }
            at += step;
            self.played += step.abs();
        }
        self.at = Some(at);
        (out, over)
    }
}

// ---- Heard at once ----

/// Frames for the next round, and what turns them into another rate.
type Rest = (VecDeque<Frame>, Option<(u32, Resampler)>);

/// A graph that plays, as the mixer of the process sees it.
pub struct Live {
    pub graph: Mutex<Graph>,
    running: AtomicBool,
    /// What is left of the last block.
    rest: Mutex<Rest>,
    /// Told about nodes that have ended and what scripts have to make.
    tell: Box<dyn Fn(Vec<u32>, Vec<Wish>) + Send + Sync>,
}

impl Live {
    pub fn new(graph: Graph, tell: impl Fn(Vec<u32>, Vec<Wish>) + Send + Sync + 'static) -> Live {
        Live { graph: Mutex::new(graph), running: AtomicBool::new(false), rest: Mutex::default(), tell: Box::new(tell) }
    }

    pub fn lock(&self) -> MutexGuard<'_, Graph> {
        lock(&self.graph)
    }

    pub fn run(&self, on: bool) {
        self.running.store(on, Ordering::Relaxed);
    }
}

impl super::sound::Instrument for Live {
    fn play(&self, out: &mut [Frame], rate: u32) -> bool {
        if !self.running.load(Ordering::Relaxed) {
            return false;
        }
        let mut rest = lock(&self.rest);
        let (left, other) = &mut *rest;
        while left.len() < out.len() {
            let mut g = lock(&self.graph);
            let own = g.rate as u32;
            let b = Bus(g.run()).mixed(2, false);
            let (ended, wishes) = (g.take_ended(), g.take_wishes());
            drop(g);
            let frames = (0..QUANTUM).map(|i| [b[0][i], b[1][i]].map(|v| if v.is_finite() { v } else { 0.0 }));
            if own == rate {
                left.extend(frames);
            } else {
                if other.as_ref().is_none_or(|o| o.0 != rate) {
                    *other = Some((rate, Resampler::new(own, rate)));
                }
                let mut same = Vec::new();
                if let Some((_, r)) = other {
                    r.push(&frames.collect::<Vec<_>>(), &mut same);
                }
                left.extend(same);
            }
            if !ended.is_empty() || !wishes.is_empty() {
                (self.tell)(ended, wishes);
            }
        }
        // The rest of the last block comes next time.
        let now = left.drain(..out.len());
        for (o, f) in out.iter_mut().zip(now) {
            *o = [o[0] + f[0], o[1] + f[1]];
        }
        true
    }
}
