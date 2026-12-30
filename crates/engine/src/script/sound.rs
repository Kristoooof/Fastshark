//! Web Audio as scripts see it. The prelude has the rules; the sound itself is
//! made in [`crate::media::graph`].

use super::host::{buffer, bytes_of};
use super::nodes::{arg_text, node_of};
use super::{Msg, World, world};
use crate::dom::NodeId;
use crate::media::codec::AudioDecoder;
use crate::media::graph::effects::{Clip, Echo, Filter, Wave, response};
use crate::media::graph::param::{Event, Param, What};
use crate::media::graph::{Block, Cable, Graph, Kind, Live, Mode, Piece, QUANTUM, Tap, Wish, Works, basic};
use crate::media::sound::{Instrument, Mixer, Resampler};
use crate::media::{Part, Reader};

use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::collections::HashMap;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

const NOTHING: Res = Ok(Value::Undefined);

/// The channels of each output, and whether there is more to come.
pub type Answer = Option<(Vec<Vec<Block>>, bool)>;

/// More than this many frames are no sound but a mistake.
const MOST: usize = 1 << 28;

#[derive(Default)]
pub struct Sounds {
    /// Ways out of the graphs, and who listens there.
    pub(super) cables: HashMap<u64, Arc<Cable>>,
    ears: HashMap<u64, Arc<Tap>>,
    graphs: HashMap<u64, Arc<Live>>,
    clips: HashMap<u64, Arc<Clip>>,
    /// Where the sound of films goes instead of the loudspeaker.
    pub taps: HashMap<NodeId, Arc<Tap>>,
    /// Films and graphs that are not played by the usual loudspeaker.
    pub speakers: HashMap<NodeId, Arc<Mixer>>,
    outs: HashMap<u64, Arc<Mixer>>,
}

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    if let Value::Num(n) = vm.arg(c, i) { n } else { 0.0 }
}

fn index(vm: &Vm, c: Call, i: usize) -> usize {
    number(vm, c, i) as usize
}

/// A number, or nothing for `null` and the like.
fn perhaps(vm: &Vm, c: Call, i: usize) -> Option<f64> {
    if let Value::Num(n) = vm.arg(c, i) { Some(n) } else { None }
}

fn graph(vm: &mut Vm, c: Call) -> Option<Arc<Live>> {
    let id = number(vm, c, 0) as u64;
    world(vm).sounds.graphs.get(&id).cloned()
}

fn floats(vm: &Vm, v: &Value) -> Vec<f32> {
    let b = bytes_of(vm, v).unwrap_or_default();
    b.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

fn doubles(vm: &Vm, v: &Value) -> Vec<f64> {
    let all = vm.array_items(v).into_iter();
    all.map(|v| if let Value::Num(n) = v { n } else { 0.0 }).collect()
}

fn give(vm: &mut Vm, v: &[f32]) -> Value {
    buffer(vm, v.iter().flat_map(|v| v.to_le_bytes()).collect())
}

fn give_all(vm: &mut Vm, all: &[Vec<f32>]) -> Value {
    let all = all.iter().map(|c| give(vm, c)).collect();
    Value::Obj(vm.new_array(all))
}

/// `(rate, channels, heard)`: gives `[number, rate]`.
fn new(vm: &mut Vm, c: Call) -> Res {
    let (rate, channels, live) = (number(vm, c, 0), index(vm, c, 1), vm.arg(c, 2).truthy());
    let w = world(vm);
    let id = w.id();
    let rate = if rate > 0.0 { rate as f32 } else { w.engine.mixer.rate() as f32 };
    let inbox = Mutex::new(w.inbox.clone());
    let tell = move |ended, wishes| {
        let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Sound(id, ended, wishes));
    };
    let g = Arc::new(Live::new(Graph::new(rate, channels), tell));
    if live {
        let weak = Arc::downgrade(&g);
        w.engine.mixer.join(w.tab, weak);
    }
    w.sounds.graphs.insert(id, g);
    Ok(Value::Obj(vm.new_array(vec![Value::Num(id as f64), Value::Num(rate.into())])))
}

/// Something about nodes for the prelude.
pub fn happened(vm: &mut Vm, id: u64, ended: Vec<u32>, wishes: Vec<Wish>) {
    if !world(vm).sounds.graphs.contains_key(&id) {
        return;
    }
    vm.enter(|vm| {
        let number = Value::Num(id as f64);
        let calls = ended.into_iter().map(|n| (n, None)).chain(wishes.into_iter().map(|w| (w.node, Some(w))));
        for (node, wish) in calls {
            let mut args = vec![number.clone(), Value::Num(node.into())];
            if let Some(w) = wish {
                args.push(Value::Num(w.time));
                let all = give_all(vm, &w.sound);
                args.push(all);
            }
            if let Err(e) = super::hook(vm, "soundEvent", &args) {
                super::report(vm, e);
            }
        }
    });
}

/// `(graph, kind, a, b, c)`
fn node(vm: &mut Vm, c: Call) -> Res {
    let kind = arg_text(vm, c, 1)?;
    let (a, b, n) = (index(vm, c, 2), index(vm, c, 3), number(vm, c, 4));
    let id = graph(vm, c).and_then(|g| g.lock().add(&kind, a, b, n));
    Ok(id.map_or(Value::Null, |n| Value::Num(n.into())))
}

/// `(graph, from, output, to, input, whether that is a parameter)`
fn link(vm: &mut Vm, c: Call) -> Res {
    if let Some(g) = graph(vm, c) {
        let n = |i| index(vm, c, i);
        g.lock().connect(n(1) as u32, n(2), n(3) as u32, n(4), vm.arg(c, 5).truthy());
    }
    NOTHING
}

/// The same with `null` for anything.
fn unlink(vm: &mut Vm, c: Call) -> Res {
    let [output, to, input] = [2, 3, 4].map(|i| perhaps(vm, c, i).map(|n| n as usize));
    let (from, param) = (index(vm, c, 1) as u32, vm.arg(c, 5).truthy());
    let to = to.map(|n| n as u32);
    let found = graph(vm, c).is_some_and(|g| g.lock().disconnect(from, output, to, input, param));
    Ok(Value::Bool(found))
}

/// `(graph, node, parameter, what, value, time, more)`: a number for `value`,
/// and otherwise whether it was possible.
fn param(vm: &mut Vm, c: Call) -> Res {
    let what = arg_text(vm, c, 3)?;
    let (v, time) = (number(vm, c, 4) as f32, number(vm, c, 5));
    let (curve, more) = (floats(vm, &vm.arg(c, 4)), number(vm, c, 6));
    let Some(g) = graph(vm, c) else { return NOTHING };
    let mut g = g.lock();
    let now = g.time();
    let Some(p) = g.node(index(vm, c, 1) as u32).and_then(|n| n.params.get_mut(index(vm, c, 2))) else {
        return NOTHING;
    };
    let what = match what.as_str() {
        "value" => return Ok(Value::Num(p.value().into())),
        "now" => {
            p.set(v, now);
            return Ok(Value::Bool(true));
        }
        "cancel" => {
            p.cancel(time);
            return Ok(Value::Bool(true));
        }
        "hold" => {
            p.hold(time.max(now));
            return Ok(Value::Bool(true));
        }
        "slow" => {
            p.slow = v != 0.0;
            return Ok(Value::Bool(true));
        }
        "linear" => What::Linear,
        "exponential" => What::Exponential,
        "target" => What::Target(more),
        "curve" => What::Curve(curve, more),
        _ => What::Set,
    };
    let e = Event { time: time.max(now), value: v, what };
    let fits = !p.collides(&e);
    if fits {
        p.plan(e, now);
    }
    Ok(Value::Bool(fits))
}

/// `(graph, node, what, value)`
fn set(vm: &mut Vm, c: Call) -> Res {
    let what = arg_text(vm, c, 2)?;
    let (v, text) = (number(vm, c, 3), vm.arg(c, 3));
    let text = if let Value::Str(s) = text { s.to_text() } else { String::new() };
    let Some(g) = graph(vm, c) else { return NOTHING };
    let mut g = g.lock();
    let rate = g.rate;
    let Some(n) = g.node(index(vm, c, 1) as u32) else { return NOTHING };
    match (what.as_str(), &mut n.kind) {
        ("count", _) => n.count = v as usize,
        ("mode", _) => {
            n.mode = match text.as_str() {
                "max" => Mode::Max,
                "explicit" => Mode::Explicit,
                _ => Mode::ClampedMax,
            }
        }
        ("plainly", _) => n.plainly = v != 0.0,
        ("type", Kind::Tone(w, _)) => *w = basic(&text, rate),
        ("type", Kind::Filter(f, _)) => *f = Filter::of(&text).unwrap_or(*f),
        ("looped", Kind::Clip(p)) => p.looped = v != 0.0,
        ("loopStart", Kind::Clip(p)) => p.span.0 = v,
        ("loopEnd", Kind::Clip(p)) => p.span.1 = v,
        ("distanceModel", Kind::Place(p)) => {
            p.far = match text.as_str() {
                "linear" => "linear",
                "exponential" => "exponential",
                _ => "inverse",
            }
        }
        ("refDistance", Kind::Place(p)) => p.reference = v,
        ("maxDistance", Kind::Place(p)) => p.most = v,
        ("rolloffFactor", Kind::Place(p)) => p.roll = v,
        ("coneInnerAngle", Kind::Place(p)) => p.cone[0] = v,
        ("coneOuterAngle", Kind::Place(p)) => p.cone[1] = v,
        ("coneOuterGain", Kind::Place(p)) => p.cone[2] = v,
        ("fftSize", Kind::Analyser(a)) => a.size = (v as usize).clamp(32, 32_768),
        ("minDecibels", Kind::Analyser(a)) => a.range.0 = v as f32,
        ("maxDecibels", Kind::Analyser(a)) => a.range.1 = v as f32,
        ("smoothingTimeConstant", Kind::Analyser(a)) => a.smooth = v as f32,
        _ => {}
    }
    NOTHING
}

/// `(graph, node, what, …)`: sound and other long lists.
fn data(vm: &mut Vm, c: Call) -> Res {
    let what = arg_text(vm, c, 2)?;
    let id = index(vm, c, 1) as u32;
    let (a, b, n) = (vm.arg(c, 3), vm.arg(c, 4), number(vm, c, 5));
    let Some(g) = graph(vm, c) else { return NOTHING };
    let clip = perhaps(vm, c, 3).and_then(|n| world(vm).sounds.clips.get(&(n as u64)).cloned());
    let rate = g.lock().rate;
    // The slow parts are done before the sound has to wait.
    let new = match what.as_str() {
        "wave" => Some(Kind::Tone(Arc::new(Wave::new(&floats(vm, &a), &floats(vm, &b), n != 0.0, rate)), 0.0)),
        "curve" => Some(Kind::Shaper(floats(vm, &a))),
        "iir" => Some(Kind::Iir(doubles(vm, &a), doubles(vm, &b), Vec::new())),
        "room" => {
            let echo = clip.as_ref().map(|c| Box::new(Echo::new(&c.channels, b.truthy(), rate)));
            Some(Kind::Room(echo, 0))
        }
        _ => None,
    };
    if what == "worklet" {
        let (numbers, counts) = (floats(vm, &a), doubles(vm, &b));
        let works = works(vm, id, n as u64, perhaps(vm, c, 6).is_some());
        let mut g = g.lock();
        if let Some(node) = g.node(id) {
            let param = |p: &[f32; 4]| Param::new(p[0].clamp(p[1], p[2].max(p[1])), (p[1], p[2]), p[3] != 0.0);
            node.params = numbers.as_chunks::<4>().0.iter().map(param).collect();
            node.kind = Kind::Worklet(counts.iter().map(|n| (*n as usize).clamp(1, 32)).collect(), works);
        }
        return NOTHING;
    }
    if what == "answer" {
        let sound = vm.array_items(&a).iter().map(|v| floats(vm, v)).collect();
        g.lock().answer(id, sound);
        return NOTHING;
    }
    let mut g = g.lock();
    let Some(node) = g.node(id) else { return NOTHING };
    match (new, &mut node.kind) {
        (Some(Kind::Tone(w, _)), Kind::Tone(old, _)) => *old = w,
        (Some(k), old) => *old = k,
        (None, Kind::Clip(p)) => p.set(clip),
        _ => {}
    }
    NOTHING
}

/// How a node asks the script that makes its sound. When that is heard at
/// once, everybody else must not wait long for it.
fn works(vm: &mut Vm, node: u32, worker: u64, is_live: bool) -> Option<Works> {
    let inbox = world(vm).workers.get(&worker)?.inbox();
    let most = Duration::from_millis(if is_live { 40 } else { 10_000 });
    let mut late = 0;
    Some(Box::new(move |piece| {
        let (outputs, (tx, rx)) = (piece.outputs.clone(), channel());
        inbox.send(Msg::Quantum(node, Box::new(piece), tx)).ok()?;
        match rx.recv_timeout(most) {
            Ok(answer) => {
                late = 0;
                answer
            }
            // Silence, unless it never comes back.
            Err(RecvTimeoutError::Timeout) if late < 50 => {
                late += 1;
                Some((outputs.iter().map(|_| Vec::new()).collect(), true))
            }
            Err(_) => None,
        }
    }))
}

/// A piece for a script in this thread.
pub fn quantum(vm: &mut Vm, node: u32, p: Piece) -> Answer {
    vm.enter(|vm| {
        let numbers = |vm: &mut Vm, l: Vec<usize>| {
            Value::Obj(vm.new_array(l.into_iter().map(|n| Value::Num(n as f64)).collect()))
        };
        let bytes = |l: &mut dyn Iterator<Item = f32>| l.flat_map(f32::to_le_bytes).collect::<Vec<u8>>();
        let inputs = numbers(vm, p.inputs.iter().map(Vec::len).collect());
        let sound = super::worker::buffer(vm, bytes(&mut p.inputs.iter().flatten().flatten().copied()));
        let params = numbers(vm, p.params.iter().map(Vec::len).collect());
        let values = super::worker::buffer(vm, bytes(&mut p.params.iter().flatten().copied()));
        let outputs = numbers(vm, p.outputs.clone());
        let args = [Value::Num(node.into()), Value::Num(p.frame as f64), inputs, sound, params, values, outputs];
        let answer = match super::hook(vm, "quantum", &args) {
            Ok(v) => vm.array_items(&v),
            Err(e) => {
                super::report(vm, e);
                return None;
            }
        };
        let made = floats(vm, answer.first()?);
        let mut blocks = made.as_chunks::<QUANTUM>().0.iter().copied();
        let sound = p.outputs.iter().map(|n| blocks.by_ref().take(*n).collect()).collect();
        Some((sound, answer.get(1).is_some_and(Value::truthy)))
    })
}

/// `(graph, node, begin, when, offset, duration)`
fn go(vm: &mut Vm, c: Call) -> Res {
    let Some(g) = graph(vm, c) else { return NOTHING };
    let (id, when) = (index(vm, c, 1) as u32, number(vm, c, 3));
    if vm.arg(c, 2).truthy() {
        g.lock().start(id, when, number(vm, c, 4), perhaps(vm, c, 5));
    } else {
        g.lock().stop(id, when);
    }
    NOTHING
}

/// `(graph, node, what, tones)`: what a node can tell.
fn read(vm: &mut Vm, c: Call) -> Res {
    let what = arg_text(vm, c, 2)?;
    let tones = floats(vm, &vm.arg(c, 3));
    let Some(g) = graph(vm, c) else { return NOTHING };
    let mut g = g.lock();
    let (frame, half) = (g.frame, f64::from(g.rate) / 2.0);
    let Some(n) = g.node(index(vm, c, 1) as u32) else { return NOTHING };
    let both = |of: &dyn Fn(f64) -> (f32, f32)| {
        let one = |t: &f32| {
            let t = f64::from(*t) / half;
            if (0.0..=1.0).contains(&t) { of(t) } else { (f32::NAN, f32::NAN) }
        };
        let (a, b): (Vec<f32>, Vec<f32>) = tones.iter().map(one).unzip();
        vec![a, b]
    };
    let out = match (&mut n.kind, what.as_str()) {
        (Kind::Analyser(a), "tones") => vec![a.tones(frame)],
        (Kind::Analyser(a), _) => vec![a.shape()],
        (Kind::Compressor(x), _) => return Ok(Value::Num(x.reduction.into())),
        (Kind::Filter(kind, _), _) => {
            let v = |i: usize| f64::from(n.params[i].value());
            let [b0, b1, b2, a1, a2] = kind.numbers(v(0) * 2f64.powf(v(1) / 1200.0) / half, v(2), v(3));
            both(&|t| response(&[b0, b1, b2], &[1.0, a1, a2], t))
        }
        (Kind::Iir(b, a, _), _) => both(&|t| response(b, a, t)),
        _ => return NOTHING,
    };
    drop(g);
    Ok(give_all(vm, &out))
}

fn run(vm: &mut Vm, c: Call) -> Res {
    let on = vm.arg(c, 1).truthy();
    if let Some(g) = graph(vm, c) {
        g.run(on);
        if on {
            let id = number(vm, c, 0) as u64;
            let w = world(vm);
            w.sounds.outs.get(&id).unwrap_or(&w.engine.mixer).wake();
        }
    }
    NOTHING
}

fn time(vm: &mut Vm, c: Call) -> Res {
    Ok(Value::Num(graph(vm, c).map_or(0.0, |g| g.lock().time())))
}

/// Without a node all of the graph is let go.
fn lose(vm: &mut Vm, c: Call) -> Res {
    match perhaps(vm, c, 1) {
        Some(n) => {
            if let Some(g) = graph(vm, c) {
                g.lock().lose(n as u32);
            }
        }
        None => {
            let id = number(vm, c, 0) as u64;
            let s = &mut world(vm).sounds;
            s.graphs.remove(&id);
            s.outs.remove(&id);
        }
    }
    NOTHING
}

/// `(rate, channels)`: keeps some sound, and gives its number.
fn keep(vm: &mut Vm, c: Call) -> Res {
    let channels = vm.array_items(&vm.arg(c, 1)).iter().map(|v| floats(vm, v)).collect();
    let clip = Clip { rate: number(vm, c, 0) as f32, channels };
    let id = world(vm).keep_clip(clip);
    Ok(Value::Num(id as f64))
}

/// `(number)`: its channels, or `(number, true)`: it is not needed any more.
fn kept(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0) as u64;
    if vm.arg(c, 1).truthy() {
        world(vm).sounds.clips.remove(&id);
        return NOTHING;
    }
    let Some(clip) = world(vm).sounds.clips.get(&id).cloned() else { return NOTHING };
    Ok(give_all(vm, &clip.channels))
}

impl World {
    fn keep_clip(&mut self, clip: Clip) -> u64 {
        let id = self.id();
        self.sounds.clips.insert(id, Arc::new(clip));
        id
    }
}

/// `(graph, frames, callback)`: works all of it out at once.
fn render(vm: &mut Vm, c: Call) -> Res {
    let (length, f) = (index(vm, c, 1), vm.arg(c, 2));
    let Some(g) = graph(vm, c) else { return NOTHING };
    let inbox = world(vm).inbox.clone();
    let id = number(vm, c, 0) as u64;
    let callback = vm.hold(f);
    world(vm).later(callback, move || {
        let mut out: Vec<Vec<f32>> = Vec::new();
        let rate = g.lock().rate;
        while out.first().map_or(0, Vec::len) < length.min(MOST) {
            let mut now = g.lock();
            let block = now.run();
            let (ended, wishes) = (now.take_ended(), now.take_wishes());
            drop(now);
            out.resize_with(block.len(), Vec::new);
            out.iter_mut().zip(&block).for_each(|(o, b)| o.extend(b));
            let asked: Vec<u32> = wishes.iter().map(|w| w.node).collect();
            if (!ended.is_empty() || !asked.is_empty()) && inbox.send(Msg::Sound(id, ended, wishes)).is_err() {
                break;
            }
            // Scripts that take part have to be waited for.
            let waits = || {
                let mut g = g.lock();
                asked.iter().any(|n| {
                    let kind = g.node(*n).map(|n| &n.kind);
                    matches!(kind, Some(Kind::Script { ready, .. }) if ready.is_empty())
                })
            };
            while waits() && Arc::strong_count(&g) > 1 {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        out.iter_mut().for_each(|c| c.truncate(length));
        Box::new(move |vm| vec![Value::Num(world(vm).keep_clip(Clip { rate, channels: out }) as f64)])
    });
    NOTHING
}

/// All of the sound in a file, with the rate that is wanted.
fn decoded(bytes: &[u8], rate: u32) -> Option<Clip> {
    let mut r = Reader::detect(bytes)?;
    if let Reader::Music(r) = &mut r {
        r.set_size(Some(bytes.len() as u64));
    }
    let mut parts = Vec::new();
    // What came before a broken place can still be heard.
    let _ = r.push(bytes, &mut parts);
    if let Reader::Music(r) = &mut r {
        r.finish(&mut parts);
    }
    let tracks = parts.iter().find_map(|p| if let Part::Start { tracks, .. } = p { Some(tracks) } else { None })?;
    let t = tracks.iter().find(|t| !t.codec.is_video())?.clone();
    let mut d = AudioDecoder::new(&t).ok()?;
    let (mut all, mut own, mut begun) = (Vec::new(), 0, false);
    for p in parts {
        let Part::Sample(s) = p else { continue };
        if s.track != t.id {
            continue;
        }
        let Ok(sound) = d.decode(&s) else { continue };
        if sound.samples.is_empty() {
            continue;
        }
        own = sound.rate;
        let early = if begun { 0 } else { (-s.pts.min(0) * i64::from(own) + 500_000) / 1_000_000 };
        begun |= s.pts + s.duration > 0;
        all.extend(sound.samples.iter().skip(early as usize));
        if all.len() > MOST {
            return None;
        }
    }
    if all.is_empty() {
        return None;
    }
    if own != rate {
        let length = (all.len() as f64 * f64::from(rate) / f64::from(own)).ceil() as usize;
        let mut same = Vec::with_capacity(length + 64);
        let mut r = Resampler::new(own, rate);
        r.push(&all, &mut same);
        r.push(&[[0.0; 2]; 64], &mut same);
        same.resize(length, [0.0; 2]);
        all = same;
    }
    let one = |i: usize| all.iter().map(|f| f[i]).collect();
    let channels = if t.size.1 == 1 { vec![one(0)] } else { vec![one(0), one(1)] };
    Some(Clip { rate: rate as f32, channels })
}

/// `(bytes, rate, callback)`: gives `[number, channels, frames]`, or nothing.
fn decode(vm: &mut Vm, c: Call) -> Res {
    let bytes = bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    let (rate, f) = (number(vm, c, 1) as u32, vm.arg(c, 2));
    let callback = vm.hold(f);
    world(vm).later(callback, move || {
        let clip = std::panic::catch_unwind(|| decoded(&bytes, rate)).ok().flatten();
        Box::new(move |vm| {
            let Some(clip) = clip else { return Vec::new() };
            let (n, length) = (clip.channels.len(), clip.channels[0].len());
            let id = world(vm).keep_clip(clip);
            vec![Value::Num(id as f64), Value::Num(n as f64), Value::Num(length as f64)]
        })
    });
    NOTHING
}

/// `(graph, node, element)`: its sound goes there from now on.
fn film(vm: &mut Vm, c: Call) -> Res {
    let Some(g) = graph(vm, c) else { return NOTHING };
    let tap = match g.lock().node(index(vm, c, 1) as u32).map(|n| &n.kind) {
        Some(Kind::Film(t)) => t.clone(),
        _ => return NOTHING,
    };
    if let Some(id) = node_of(vm, &vm.arg(c, 2)) {
        world(vm).tap_film(id, tap);
    }
    NOTHING
}

/// `(graph, or an element with a film, name)`: which loudspeaker plays it.
fn speaker(vm: &mut Vm, c: Call) -> Res {
    let (g, film, name) = (graph(vm, c), node_of(vm, &vm.arg(c, 0)), arg_text(vm, c, 1)?);
    let id = number(vm, c, 0) as u64;
    let w = world(vm);
    let to = w.engine.mixer.on(&name);
    if let Some(node) = film {
        w.film_speaker(node, &to);
        w.sounds.speakers.insert(node, to);
    } else if let Some(g) = g {
        let weak: Weak<dyn Instrument> = Arc::downgrade(&g) as _;
        let old = w.sounds.outs.insert(id, to.clone());
        old.as_ref().unwrap_or(&w.engine.mixer).leave(&weak);
        to.join(w.tab, weak);
        to.wake();
    }
    NOTHING
}

/// `(graph, sink)`: the number of what comes out there.
fn cable(vm: &mut Vm, c: Call) -> Res {
    let Some(g) = graph(vm, c) else { return Ok(Value::Num(0.0)) };
    let cable = match g.lock().node(index(vm, c, 1) as u32).map(|n| &n.kind) {
        Some(Kind::Sink(c)) => c.clone(),
        _ => return Ok(Value::Num(0.0)),
    };
    let id = super::worker::next_id();
    world(vm).sounds.cables.insert(id, cable);
    Ok(Value::Num(id as f64))
}

/// `(cable, graph, node)`: the sound goes on to that node. `(cable)`: the
/// number of an ear, for 48000 frames per second.
fn listen(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0) as u64;
    let Some(cable) = world(vm).sounds.cables.get(&id).cloned() else { return Ok(Value::Num(0.0)) };
    if perhaps(vm, c, 1).is_none() {
        let (ear, tap) = (super::worker::next_id(), Arc::new(Tap::default()));
        cable.listen(&tap, 48_000);
        world(vm).sounds.ears.insert(ear, tap);
        return Ok(Value::Num(ear as f64));
    }
    let other = number(vm, c, 1) as u64;
    if let Some(g) = world(vm).sounds.graphs.get(&other).cloned() {
        let mut g = g.lock();
        let rate = g.rate as u32;
        if let Some(Kind::Film(tap)) = g.node(index(vm, c, 2) as u32).map(|n| &n.kind) {
            cable.listen(tap, rate);
        }
    }
    NOTHING
}

/// `(ear)`: what it has heard since the last time; `(ear, true)`: it is not
/// needed any more.
fn hear(vm: &mut Vm, c: Call) -> Res {
    let (id, is_last) = (number(vm, c, 0) as u64, vm.arg(c, 1).truthy());
    let ears = &mut world(vm).sounds.ears;
    let tap = if is_last { ears.remove(&id) } else { ears.get(&id).cloned() };
    let Some(tap) = tap else { return NOTHING };
    let bytes = tap.take().iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
    Ok(buffer(vm, bytes))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("soundNew", 3, new),
    ("soundCable", 2, cable),
    ("soundListen", 3, listen),
    ("soundHear", 2, hear),
    ("soundNode", 5, node),
    ("soundLink", 6, link),
    ("soundUnlink", 6, unlink),
    ("soundParam", 7, param),
    ("soundSet", 4, set),
    ("soundData", 6, data),
    ("soundGo", 6, go),
    ("soundRead", 4, read),
    ("soundRun", 2, run),
    ("soundTime", 1, time),
    ("soundLose", 2, lose),
    ("soundKeep", 2, keep),
    ("soundKept", 2, kept),
    ("soundRender", 3, render),
    ("soundDecode", 3, decode),
    ("soundFilm", 3, film),
    ("soundSpeaker", 2, speaker),
];
