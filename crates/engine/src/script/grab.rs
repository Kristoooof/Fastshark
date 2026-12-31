//! `getUserMedia` and passkeys for scripts.

use super::host::{buffer, bytes_of};
use super::nodes::{arg_text, text_value};
use super::worker::next_id;
use super::{Msg, hook, world};
use crate::capture::{DEVICES, Ear, Event, Eye, HOST, KEEPS, Kind, Open, Wanted, Why};
use crate::media::graph::Cable;
use crate::passkey::{self, INSIDE, Known, New, WAYS, Wish};
use crate::rtc::sound::RATE;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const NOTHING: Res = Ok(Value::Undefined);
const MOST: usize = 16;

pub(super) struct Grab {
    open: Box<dyn Open>,
    pictures: Arc<AtomicUsize>,
}

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    if let Value::Num(n) = vm.arg(c, i) { n } else { 0.0 }
}

/// `(microphone, camera, whether that is the screen, width, height, pictures
/// per second, without echo, without noise, evenly loud)`: the number, and the cable with the sound. Nothing if there
/// are no devices at all.
fn open(vm: &mut Vm, c: Call) -> Res {
    let sound = if vm.arg(c, 0).is_nullish() {
        None
    } else {
        let [no_echo, no_noise, even] = [6, 7, 8].map(|i| vm.arg(c, i).truthy());
        Some(Ear { device: arg_text(vm, c, 0)?, no_echo, no_noise, even })
    };
    let picture = if vm.arg(c, 1).is_nullish() {
        None
    } else {
        Some(Eye {
            device: arg_text(vm, c, 1)?,
            screen: vm.arg(c, 2).truthy(),
            width: number(vm, c, 3).clamp(16.0, 3840.0) as u32,
            height: number(vm, c, 4).clamp(16.0, 2160.0) as u32,
            rate: number(vm, c, 5).clamp(1.0, 60.0) as u32,
        })
    };
    begin(vm, Wanted { sound, picture, ..Default::default() })
}

/// `(whether it has to be exact)`: the place of the computer, again and again.
fn place(vm: &mut Vm, c: Call) -> Res {
    let exact = vm.arg(c, 0).truthy();
    begin(vm, Wanted { place: Some(exact), ..Default::default() })
}

/// `(language, whether it goes on, whether guesses are wanted)`
fn listen(vm: &mut Vm, c: Call) -> Res {
    let language = arg_text(vm, c, 0)?;
    let (goes_on, guesses) = (vm.arg(c, 1).truthy(), vm.arg(c, 2).truthy());
    let listen = crate::capture::Listen { language, goes_on, guesses };
    begin(vm, Wanted { listen: Some(Box::new(listen)), ..Default::default() })
}

/// What the user has copied last.
fn paste(vm: &mut Vm, _: Call) -> Res {
    begin(vm, Wanted { paste: true, ..Default::default() })
}

/// Whether the page may use passkeys of this domain.
fn key_may(vm: &mut Vm, c: Call) -> Res {
    let domain = arg_text(vm, c, 0)?;
    Ok(Value::Bool(passkey::belongs(&world(vm).url, &domain)))
}

fn key_kept(vm: &mut Vm, _: Call) -> Res {
    let url = world(vm).url.clone();
    Ok(Value::Bool(KEEPS.get().is_some_and(|k| k(&url))))
}

/// `(domain, challenge, milliseconds, where, how sure, numbers and ways of
/// known keys)`, and for a new one `(name of the site, number and names of the
/// user, kinds, whether it is found without its number)`.
fn key(vm: &mut Vm, c: Call) -> Res {
    let bytes = |vm: &Vm, i| bytes_of(vm, &vm.arg(c, i)).unwrap_or_default();
    let list = |vm: &Vm, i| {
        let v = vm.arg(c, i);
        vm.array_items(&v)
    };
    let int = |v: &Value| if let Value::Num(n) = v { *n } else { 0.0 };
    let known = list(vm, 5);
    let known = known.as_chunks::<2>().0.iter();
    let known = known.map(|[id, w]| Known { id: bytes_of(vm, id).unwrap_or_default(), ways: int(w) as u32 }).collect();
    let new = if vm.arg(c, 6).is_nullish() {
        None
    } else {
        Some(New {
            site: arg_text(vm, c, 6)?,
            user: bytes(vm, 7),
            name: arg_text(vm, c, 8)?,
            shown: arg_text(vm, c, 9)?,
            kinds: list(vm, 10).iter().map(|v| int(v) as i32).collect(),
            kept: number(vm, c, 11) as u8,
        })
    };
    let wish = Wish {
        domain: arg_text(vm, c, 0)?,
        challenge: bytes(vm, 1),
        patience: number(vm, c, 2).clamp(0.0, 3.6e6) as u32,
        place: number(vm, c, 3) as u8,
        sure: number(vm, c, 4) as u8,
        known,
        new,
    };
    begin(vm, Wanted { key: Some(Box::new(wish)), ..Default::default() })
}

/// What [`passkey::public`] says about the data of a new key.
fn key_public(vm: &mut Vm, c: Call) -> Res {
    let found = bytes_of(vm, &vm.arg(c, 0)).and_then(|b| passkey::public(&b));
    let Some((kind, key)) = found else { return Ok(Value::Null) };
    let key = key.map_or(Value::Null, |k| buffer(vm, k));
    Ok(Value::Obj(vm.new_array(vec![Value::Num(kind.into()), key])))
}

fn begin(vm: &mut Vm, wanted: Wanted) -> Res {
    let w = world(vm);
    let Some(host) = HOST.get().filter(|_| w.grabs.len() < MOST) else { return Ok(Value::Null) };
    let (id, inbox, pictures) = (next_id(), Mutex::new(w.inbox.clone()), Arc::new(AtomicUsize::new(0)));
    let cable = Arc::new(Cable::live(RATE));
    let (out, waiting) = (cable.clone(), pictures.clone());
    let tell = move |e: Event| {
        let e = match e {
            // Nobody has to wake the page up for that.
            Event::Sound(s) => return out.push(&s),
            Event::Picture(..) if waiting.load(Ordering::Relaxed) >= 3 => return,
            e => e,
        };
        if let Event::Picture(..) = e {
            waiting.fetch_add(1, Ordering::Relaxed);
        }
        let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Grab(id, Box::new(e)));
    };
    let Some(open) = host(&w.url, wanted, Arc::new(tell)) else { return Ok(Value::Null) };
    w.grabs.insert(id, Grab { open, pictures });
    let number = next_id();
    w.sounds.cables.insert(number, cable);
    Ok(Value::Obj(vm.new_array(vec![Value::Num(id as f64), Value::Num(number as f64)])))
}

/// `(number, whether the picture or the sound, whether that was all)`
fn stop(vm: &mut Vm, c: Call) -> Res {
    let (id, picture, all) = (number(vm, c, 0) as u64, vm.arg(c, 1).truthy(), vm.arg(c, 2).truthy());
    let grabs = &mut world(vm).grabs;
    if let Some(g) = grabs.get(&id) {
        g.open.stop(picture);
    }
    if all {
        grabs.remove(&id);
    }
    NOTHING
}

/// Kind, number and name of each device.
fn devices(vm: &mut Vm, _: Call) -> Res {
    let url = world(vm).url.clone();
    let all = DEVICES.get().map(|d| d(&url)).unwrap_or_default();
    let mut out = Vec::new();
    for d in all {
        let kind = match d.kind {
            Kind::Microphone => "audioinput",
            Kind::Camera => "videoinput",
            Kind::Speaker => "audiooutput",
            Kind::Place => "geolocation",
            Kind::Clipboard => "clipboard",
            Kind::Notes => continue,
        };
        out.extend([text_value(kind), text_value(&d.id), text_value(&d.name)]);
    }
    Ok(Value::Obj(vm.new_array(out)))
}

pub(super) fn happened(vm: &mut Vm, id: u64, e: Event) {
    let Some(g) = world(vm).grabs.get(&id) else { return };
    if let Event::Picture(..) = e {
        g.pictures.fetch_sub(1, Ordering::Relaxed);
    }
    if let Event::Refused(_) = e {
        world(vm).grabs.remove(&id);
    }
    vm.enter(|vm| {
        let maybe = |v: Option<String>| v.map_or(Value::Null, |v| text_value(&v));
        let (kind, args) = match e {
            Event::Allowed { sound, picture } => ("allowed", vec![maybe(sound), maybe(picture)]),
            Event::Refused(why) => {
                let why = match why {
                    Why::Denied => "NotAllowedError",
                    Why::Missing => "NotFoundError",
                    Why::Busy => "NotReadableError",
                    Why::Known => "InvalidStateError",
                    Why::Unable => "NotSupportedError",
                };
                ("refused", vec![text_value(why)])
            }
            Event::Picture(w, h, data) => {
                ("picture", vec![buffer(vm, data), Value::Num(w.into()), Value::Num(h.into())])
            }
            Event::Place(p) => ("place", vec![text_value(&p)]),
            Event::Clip(c) => {
                let file = c.picture.and_then(|(size, data)| crate::image::png_of(size, data));
                ("clip", vec![maybe(c.text), maybe(c.html), file.map_or(Value::Null, |f| buffer(vm, f))])
            }
            Event::Key(p) => {
                let ways = WAYS.iter().enumerate().filter(|(i, w)| p.ways >> i & 1 == 1 && !w.is_empty());
                let ways = ways.map(|(_, w)| text_value(w)).collect();
                let all = vec![
                    buffer(vm, p.id),
                    buffer(vm, p.client),
                    buffer(vm, p.data),
                    buffer(vm, p.signature),
                    p.user.map_or(Value::Null, |u| buffer(vm, u)),
                    Value::Obj(vm.new_array(ways)),
                    Value::Bool(p.ways & INSIDE != 0),
                    p.kept.map_or(Value::Null, Value::Bool),
                ];
                ("key", vec![Value::Obj(vm.new_array(all))])
            }
            Event::Ended(picture) => ("ended", vec![Value::Bool(picture)]),
            Event::Words(all, is_final) => {
                let all = all.iter().flat_map(|(t, sure)| [text_value(t), Value::Num(f64::from(*sure))]).collect();
                ("words", vec![Value::Obj(vm.new_array(all)), Value::Bool(is_final)])
            }
            Event::Voice(on) => ("voice", vec![Value::Bool(on)]),
            Event::Nothing => ("nothing", vec![]),
            Event::Sound(_) | Event::Clicked => return,
        };
        let args: Vec<Value> = [Value::Num(id as f64), text_value(kind)].into_iter().chain(args).collect();
        if let Err(e) = hook(vm, "grabEvent", &args) {
            super::report(vm, e);
        }
    });
}

/// The data of a new key as pages get it.
fn key_attested(vm: &mut Vm, c: Call) -> Res {
    let b = bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    Ok(buffer(vm, passkey::attested(&b)))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("grab", 9, open),
    ("grabPaste", 0, paste),
    ("grabPlace", 1, place),
    ("grabListen", 3, listen),
    ("grabStop", 3, stop),
    ("grabDevices", 0, devices),
    ("grabKey", 12, key),
    ("keyMay", 1, key_may),
    ("keyKept", 0, key_kept),
    ("keyPublic", 1, key_public),
    ("keyAttested", 1, key_attested),
];
