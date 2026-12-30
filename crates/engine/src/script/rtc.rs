//! Calls between browsers for scripts, see `rtc.js`.

use super::host::{buffer, bytes_of};
use super::nodes::{arg_text, text_value};
use super::worker::next_id;
use super::{Msg, hook, world};
use crate::fast::HashMap;
use crate::media::encode::Planes;
use crate::media::graph::{Cable, Tap};
use crate::media::{Codec, hard};
use crate::rtc::peer::{Happened, Helper, Link, NewChannel, Order, Paper, Peer, Stream, secret};
use crate::rtc::sound::RATE;
use fastshark_js::code::Code;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

const NOTHING: Res = Ok(Value::Undefined);
/// Calls of one page at a time.
const MOST: usize = 100;
/// Pictures on their way to the page. With more of them it is too slow.
const ENOUGH: usize = 3;

pub(super) struct Talk {
    peer: Peer,
    pictures: Arc<AtomicUsize>,
    /// Whether the sound of a section is on.
    voices: HashMap<String, Arc<AtomicBool>>,
}

#[derive(Default)]
pub(super) struct Talks {
    all: HashMap<u64, Talk>,
    papers: HashMap<u64, Paper>,
}

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    if let Value::Num(n) = vm.arg(c, i) { n } else { 0.0 }
}

fn perhaps(vm: &Vm, c: Call, i: usize) -> Option<u16> {
    if let Value::Num(n) = vm.arg(c, i) { Some(n as u16) } else { None }
}

fn list(vm: &mut Vm, all: impl IntoIterator<Item = Value>) -> Value {
    Value::Obj(vm.new_array(all.into_iter().collect()))
}

/// Gives an order to the call that comes first in the arguments.
fn order(vm: &mut Vm, c: Call, o: Order) -> Res {
    let n = number(vm, c, 0) as u64;
    if let Some(t) = world(vm).talks.all.get(&n) {
        t.peer.order(o);
    }
    NOTHING
}

/// A certificate: its number and its print.
fn paper(vm: &mut Vm, _: Call) -> Res {
    let Some(p) = Paper::new() else { return Ok(Value::Null) };
    let id = next_id();
    let print = text_value(&p.print);
    let all = &mut world(vm).talks.papers;
    if all.len() >= 1000 {
        return Ok(Value::Null);
    }
    all.insert(id, p);
    Ok(list(vm, [Value::Num(id as f64), print]))
}

/// `(count)`: letters that nobody can guess.
fn letters(vm: &mut Vm, c: Call) -> Res {
    Ok(text_value(&secret(number(vm, c, 0).clamp(1.0, 256.0) as usize)))
}

/// `(certificate)`: the number of a new call.
fn open(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 0) as u64;
    let w = world(vm);
    if w.talks.all.len() >= MOST {
        return Ok(Value::Null);
    }
    let Some(p) = w.talks.papers.get(&n) else { return Ok(Value::Null) };
    let id = next_id();
    let inbox = Mutex::new(w.inbox.clone());
    let pictures = Arc::new(AtomicUsize::new(0));
    let waiting = pictures.clone();
    let tell = move |h: Happened| {
        if let Happened::Picture(..) = h {
            if waiting.load(Ordering::Relaxed) >= ENOUGH {
                return;
            }
            waiting.fetch_add(1, Ordering::Relaxed);
        }
        let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Rtc(id, Box::new(h)));
    };
    let Some(peer) = Peer::new(p, Arc::new(tell)) else { return Ok(Value::Null) };
    w.talks.all.insert(id, Talk { peer, pictures, voices: HashMap::default() });
    Ok(Value::Num(id as f64))
}

fn close(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 0) as u64;
    world(vm).talks.all.remove(&n);
    NOTHING
}

/// `(call, servers, only by way of them)`: each one with whether it passes
/// packets on, its host, port, name, password and address.
fn gather(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 1);
    let mut helpers = Vec::new();
    for s in vm.array_items(&v).into_iter().take(32) {
        let parts = vm.array_items(&s);
        let [turn, host, Value::Num(port), user, password, url, line] = &parts[..] else { continue };
        let text = |v: &Value| vm.display(v);
        helpers.push(Helper {
            turn: turn.truthy(),
            line: if let Value::Bool(safe) = line { Some(*safe) } else { None },
            host: text(host),
            port: *port as u16,
            user: text(user),
            password: text(password),
            url: text(url),
        });
    }
    let only = vm.arg(c, 2).truthy();
    order(vm, c, Order::Gather(helpers, only))
}

/// `(call, text, leads, name, password, streams)`: section, number and the
/// number for what is sent again, one after the other, and the name of the
/// size.
fn agree(vm: &mut Vm, c: Call) -> Res {
    let (text, leads) = (arg_text(vm, c, 1)?, vm.arg(c, 2).truthy());
    let creds = (arg_text(vm, c, 3)?, arg_text(vm, c, 4)?);
    let v = vm.arg(c, 5);
    let all = vm.array_items(&v);
    let streams = all.as_chunks::<4>().0.iter().map(|[s, n, again, size]| Stream {
        section: vm.display(s),
        number: if let Value::Num(n) = n { *n as u32 } else { 1 },
        again: if let Value::Num(n) = again { Some(*n as u32) } else { None },
        size: if size.is_nullish() { None } else { Some(vm.display(size)) },
    });
    let streams = streams.collect();
    order(vm, c, Order::Agree { text, leads, streams, creds })
}

fn candidate(vm: &mut Vm, c: Call) -> Res {
    let line = arg_text(vm, c, 1)?;
    order(vm, c, Order::Candidate(line))
}

/// `(call, channel, label, protocol, in order, longest time, tries, number
/// both know)`
fn channel(vm: &mut Vm, c: Call) -> Res {
    let new = NewChannel {
        number: number(vm, c, 1) as u64,
        label: arg_text(vm, c, 2)?,
        protocol: arg_text(vm, c, 3)?,
        ordered: vm.arg(c, 4).truthy(),
        lifetime: perhaps(vm, c, 5),
        tries: perhaps(vm, c, 6),
        agreed: perhaps(vm, c, 7),
    };
    order(vm, c, Order::Channel(new))
}

/// `(call, channel, text or bytes)`: how many bytes that are.
fn say(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 2);
    let (binary, data) = match bytes_of(vm, &v) {
        Some(b) => (true, b),
        None => (false, arg_text(vm, c, 2)?.into_bytes()),
    };
    let (n, count) = (number(vm, c, 1) as u64, data.len());
    order(vm, c, Order::Say(n, binary, data))?;
    Ok(Value::Num(count as f64))
}

fn hang(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 1) as u64;
    order(vm, c, Order::Hang(n))
}

/// `(call, section, kind of packet, channels, cable)`: sends the sound of a
/// cable, or nothing any more.
fn speak(vm: &mut Vm, c: Call) -> Res {
    let (n, section) = (number(vm, c, 0) as u64, arg_text(vm, c, 1)?);
    let (pt, channels, cable) = (number(vm, c, 2) as u8, number(vm, c, 3) as usize, number(vm, c, 4) as u64);
    let w = world(vm);
    let cable = w.sounds.cables.get(&cable).cloned();
    let Some(t) = w.talks.all.get_mut(&n) else { return NOTHING };
    let source = cable.map(|cable| {
        let tap = Arc::new(Tap::default());
        cable.listen(&tap, RATE);
        let on = t.voices.entry(section.clone()).or_insert_with(|| Arc::new(AtomicBool::new(true)));
        (tap, on.clone())
    });
    t.peer.order(Order::Speak(section, pt, channels, source));
    NOTHING
}

/// `(call, section, on)`
fn mute(vm: &mut Vm, c: Call) -> Res {
    let (n, section, on) = (number(vm, c, 0) as u64, arg_text(vm, c, 1)?, vm.arg(c, 2).truthy());
    if let Some(t) = world(vm).talks.all.get_mut(&n) {
        t.voices.entry(section).or_insert_with(|| Arc::new(AtomicBool::new(on))).store(on, Ordering::Relaxed);
    }
    NOTHING
}

/// The number of a new cable for sound that comes from the other side.
fn cable(vm: &mut Vm, _: Call) -> Res {
    let id = next_id();
    world(vm).sounds.cables.insert(id, Arc::new(Cable::live(RATE)));
    Ok(Value::Num(id as f64))
}

/// `(call, section, cable)`
fn hear(vm: &mut Vm, c: Call) -> Res {
    let (section, id) = (arg_text(vm, c, 1)?, number(vm, c, 2) as u64);
    let Some(cable) = world(vm).sounds.cables.get(&id).cloned() else { return NOTHING };
    order(vm, c, Order::Hear(section, cable))
}

fn codec(name: &str) -> Option<Codec> {
    Some(match name {
        "VP8" => Codec::Vp8,
        "VP9" => Codec::Vp9,
        "H264" => Codec::H264,
        "AV1" => Codec::Av1,
        _ => return None,
    })
}

/// `(codec)`: whether pictures can be sent like this.
fn can_send(vm: &mut Vm, c: Call) -> Res {
    let codec = codec(&arg_text(vm, c, 0)?);
    let can = match codec {
        Some(Codec::Vp8 | Codec::Vp9) => true,
        Some(Codec::H264) => hard::can_encode(Codec::H264),
        _ => false,
    };
    Ok(Value::Bool(can))
}

/// `(call, section, kind of packet, codec)`: sends pictures from now on, or
/// none any more.
fn show(vm: &mut Vm, c: Call) -> Res {
    let (section, pt) = (arg_text(vm, c, 1)?, number(vm, c, 2) as u8);
    let codec = if vm.arg(c, 3).is_nullish() { None } else { codec(&arg_text(vm, c, 3)?) };
    order(vm, c, Order::Show(section, pt, codec))
}

/// `(call, section, planes, width, height)`. Whether there is time for one.
fn picture(vm: &mut Vm, c: Call) -> Res {
    let (n, section) = (number(vm, c, 0) as u64, arg_text(vm, c, 1)?);
    let wanted = world(vm).talks.all.get(&n).is_some_and(|t| t.peer.is_wanted(&section));
    if !wanted {
        return Ok(Value::Bool(false));
    }
    let v = vm.arg(c, 2);
    let Some(data) = bytes_of(vm, &v) else { return Ok(Value::Bool(true)) };
    let (width, height) = (number(vm, c, 3) as usize, number(vm, c, 4) as usize);
    let fits = (1..=8192).contains(&width) && (1..=8192).contains(&height) && data.len() >= Planes::size(width, height);
    if let Some(t) = world(vm).talks.all.get(&n).filter(|_| fits) {
        t.peer.show(&section, Planes { width, height, data });
    }
    Ok(Value::Bool(fits))
}

/// `(call, section, bits per second, how many hundredths smaller)`
fn limit(vm: &mut Vm, c: Call) -> Res {
    let section = arg_text(vm, c, 1)?;
    let bits = if let Value::Num(n) = vm.arg(c, 2) { Some(n.clamp(0.0, 1e8) as u32) } else { None };
    let less = number(vm, c, 3).clamp(100.0, 10_000.0) as u32;
    order(vm, c, Order::Limit(section, bits, less))
}

/// `(call, section, whether ours, on)`: a script sees the frames of it.
fn turn(vm: &mut Vm, c: Call) -> Res {
    let (section, ours, on) = (arg_text(vm, c, 1)?, vm.arg(c, 2).truthy(), vm.arg(c, 3).truthy());
    order(vm, c, Order::Turn(section, ours, on))
}

/// `(call, number of the frame, its bytes)`
fn turned(vm: &mut Vm, c: Call) -> Res {
    let Some(data) = bytes_of(vm, &vm.arg(c, 2)) else { return NOTHING };
    let n = number(vm, c, 1) as u64;
    order(vm, c, Order::Turned(n, data))
}

/// `(call, section, whether ours)`: a whole picture is wanted.
fn whole(vm: &mut Vm, c: Call) -> Res {
    let (section, ours) = (arg_text(vm, c, 1)?, vm.arg(c, 2).truthy());
    order(vm, c, if ours { Order::Whole(section) } else { Order::Lost(section) })
}

/// `(call, section, kind of packet, key, milliseconds)`
fn tone(vm: &mut Vm, c: Call) -> Res {
    let (section, pt, long) = (arg_text(vm, c, 1)?, number(vm, c, 2) as u8, number(vm, c, 4) as u32);
    let Some(key) = arg_text(vm, c, 3)?.chars().next() else { return NOTHING };
    order(vm, c, Order::Tone(section, pt, key, long))
}

/// `(call)`: bytes sent and received, time there and back, bits per second,
/// both addresses, and then for each section what is known about it.
fn numbers(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 0) as u64;
    let Some(t) = world(vm).talks.all.get(&n) else { return NOTHING };
    let n = t.peer.numbers.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let num = |v: f64| Value::Num(v);
    let maybe = |v: Option<f64>| v.map_or(Value::Null, Value::Num);
    let mut parts = Vec::new();
    for (section, ours, p) in n.parts {
        let all = [
            text_value(&section),
            Value::Bool(ours),
            num(p.packets as f64),
            num(p.bytes as f64),
            num(p.lost as f64),
            num(p.plis as f64),
            num(p.nacks as f64),
            num(p.jitter),
            num(p.level.into()),
            num(p.pictures as f64),
            num(p.keys as f64),
            num(p.size.0 as f64),
            num(p.size.1 as f64),
            num(p.samples as f64),
            num(p.concealed as f64),
        ];
        parts.push(list(vm, all));
    }
    let parts = list(vm, parts);
    Ok(list(vm, [num(n.sent as f64), num(n.received as f64), maybe(n.trip), maybe(n.bits), parts]))
}

/// Something has happened in a call.
pub(super) fn happened(vm: &mut Vm, id: u64, h: Happened) {
    let Some(t) = world(vm).talks.all.get(&id) else { return };
    if let Happened::Picture(..) = h {
        t.pictures.fetch_sub(1, Ordering::Relaxed);
    }
    vm.enter(|vm| {
        let num = |v: f64| Value::Num(v);
        let maybe = |v: Option<u16>| v.map_or(Value::Null, |v| Value::Num(v.into()));
        let (kind, args) = match h {
            Happened::Candidate(line, url) => ("candidate", vec![text_value(&line), text_value(&url)]),
            Happened::CandidateFailed { url, code } => ("noCandidate", vec![text_value(&url), num(code.into())]),
            Happened::Gathered => ("gathered", Vec::new()),
            Happened::Link(l) => {
                let l = match l {
                    Link::Checking => "checking",
                    Link::Connected => "connected",
                    Link::Completed => "completed",
                    Link::Disconnected => "disconnected",
                    Link::Failed => "failed",
                };
                ("link", vec![text_value(l)])
            }
            Happened::Safe => ("safe", Vec::new()),
            Happened::Closed => ("closed", Vec::new()),
            Happened::Offered { number, id, config: c } => {
                let more = [num(id.into()), text_value(&c.label), text_value(&c.protocol), Value::Bool(c.ordered)];
                let rest = [maybe(c.lifetime), maybe(c.tries), Value::Bool(c.agreed.is_some())];
                ("offered", [num(number as f64)].into_iter().chain(more).chain(rest).collect())
            }
            Happened::Open(n, id) => ("open", vec![num(n as f64), num(id.into())]),
            Happened::Said(n, binary, data) => {
                let data = if binary { buffer(vm, data) } else { text_value(&String::from_utf8_lossy(&data)) };
                ("said", vec![num(n as f64), data])
            }
            Happened::Waiting(n, count) => ("waiting", vec![num(n as f64), num(count as f64)]),
            Happened::Hung(n) => ("hung", vec![num(n as f64)]),
            Happened::Began(section) => ("began", vec![text_value(&section)]),
            Happened::Moving(m) => {
                let named = [text_value(&m.section), Value::Bool(m.ours), num(m.number as f64), Value::Bool(m.key)];
                let about = [num(m.pt.into()), num(m.time.into()), num(m.sequence as f64)];
                let size = [num(m.size.0 as f64), num(m.size.1 as f64)];
                let about = list(vm, about.into_iter().chain(size));
                let data = buffer(vm, m.data);
                ("moving", named.into_iter().chain([data, about]).collect())
            }
            Happened::Picture(section, p) => {
                let data = super::codecs::halves(&p);
                let known = |v: Option<u8>| num(v.map_or(2.0, f64::from));
                let size = [num(p.width as f64), num(p.height as f64)];
                let colors = [known(p.colors.matrix), known(p.colors.transfer), Value::Bool(p.colors.full)];
                let picture = [text_value(&section), buffer(vm, data)];
                ("picture", picture.into_iter().chain(size).chain(colors).collect())
            }
        };
        let args: Vec<Value> = [num(id as f64), text_value(kind)].into_iter().chain(args).collect();
        if let Err(e) = hook(vm, "rtcEvent", &args) {
            super::report(vm, e);
        }
    });
}

fn kit(vm: &mut Vm, _: Call) -> Res {
    static CODE: OnceLock<Option<Arc<Code>>> = OnceLock::new();
    super::host::kit(vm, "rtc", include_str!("rtc.js"), &CODE)
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("rtcKit", 0, kit),
    ("rtcPaper", 0, paper),
    ("rtcLetters", 1, letters),
    ("rtcOpen", 1, open),
    ("rtcClose", 1, close),
    ("rtcGather", 3, gather),
    ("rtcAgree", 6, agree),
    ("rtcCandidate", 2, candidate),
    ("rtcChannel", 8, channel),
    ("rtcSay", 3, say),
    ("rtcHang", 2, hang),
    ("rtcSpeak", 5, speak),
    ("rtcMute", 3, mute),
    ("rtcCable", 0, cable),
    ("rtcHear", 3, hear),
    ("rtcCanSend", 1, can_send),
    ("rtcShow", 4, show),
    ("rtcPicture", 5, picture),
    ("rtcLimit", 4, limit),
    ("rtcTone", 5, tone),
    ("rtcTurn", 4, turn),
    ("rtcTurned", 3, turned),
    ("rtcWhole", 3, whole),
    ("rtcNumbers", 1, numbers),
];
