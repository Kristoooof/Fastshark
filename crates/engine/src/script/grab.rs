//! `getUserMedia` for scripts.

use super::host::buffer;
use super::nodes::{arg_text, text_value};
use super::worker::next_id;
use super::{Msg, hook, world};
use crate::capture::{DEVICES, Ear, Event, Eye, HOST, Kind, Open, Wanted, Why};
use crate::media::graph::Cable;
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
    begin(vm, Wanted { sound, picture, place: None })
}

/// `(whether it has to be exact)`: the place of the computer, again and again.
fn place(vm: &mut Vm, c: Call) -> Res {
    let exact = vm.arg(c, 0).truthy();
    begin(vm, Wanted { sound: None, picture: None, place: Some(exact) })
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
                };
                ("refused", vec![text_value(why)])
            }
            Event::Picture(w, h, data) => {
                ("picture", vec![buffer(vm, data), Value::Num(w.into()), Value::Num(h.into())])
            }
            Event::Place(p) => ("place", vec![text_value(&p)]),
            Event::Ended(picture) => ("ended", vec![Value::Bool(picture)]),
            Event::Sound(_) => return,
        };
        let args: Vec<Value> = [Value::Num(id as f64), text_value(kind)].into_iter().chain(args).collect();
        if let Err(e) = hook(vm, "grabEvent", &args) {
            super::report(vm, e);
        }
    });
}

pub const NATIVES: &[(&str, u32, Native)] =
    &[("grab", 9, open), ("grabPlace", 1, place), ("grabStop", 3, stop), ("grabDevices", 0, devices)];
