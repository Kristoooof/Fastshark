//! Notifications: from a page, and from a service worker, whose ones outlive it.

use super::host::{buffer, bytes_of, num, number};
use super::nodes::{arg_text, text_value};
use super::{Msg, world};
use crate::capture::{self, Event, HOST, Kind, Note, Open, Wanted};
use crate::services;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use url::Url;

const NOTHING: Res = Ok(Value::Undefined);
/// Of one page or one worker.
const MOST: usize = 50;
/// Sides of the picture in it.
pub const ICON: u32 = 96;

/// One that a service worker has shown.
struct Kept {
    page: Url,
    registration: u64,
    tag: String,
    /// Everything the script said about it.
    about: String,
    _open: Box<dyn Open>,
}

static KEPT: Mutex<BTreeMap<u64, Kept>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

fn kept() -> MutexGuard<'static, BTreeMap<u64, Kept>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cut(s: String, most: usize) -> String {
    if s.chars().count() <= most { s } else { s.chars().take(most).collect() }
}

/// Arguments from `at` on: title, text, whether it is silent, whether it stays,
/// and its picture.
fn note(vm: &mut Vm, c: Call, at: usize) -> Res<Note> {
    let icon = bytes_of(vm, &vm.arg(c, at + 4)).filter(|b| b.len() == (ICON * ICON * 4) as usize);
    Ok(Note {
        ask: false,
        title: cut(arg_text(vm, c, at)?, 200),
        body: cut(arg_text(vm, c, at + 1)?, 1000),
        silent: vm.arg(c, at + 2).truthy(),
        stays: vm.arg(c, at + 3).truthy(),
        icon,
    })
}

fn wanted(note: Note) -> Wanted {
    Wanted { note: Some(Box::new(note)), ..Default::default() }
}

/// What the user has said: `granted`, `denied`, or `default`.
fn may(vm: &mut Vm, _: Call) -> Res {
    let url = world(vm).url.clone();
    let all = capture::DEVICES.get().filter(|_| services::is_allowed(&url)).map(|d| d(&url));
    let own = all.as_ref().and_then(|l| l.iter().find(|d| d.kind == Kind::Notes));
    Ok(text_value(match own.map(|d| &*d.id) {
        Some("1") => "granted",
        None if all.is_some() => "default",
        _ => "denied",
    }))
}

/// Begins a wish of this page. What happens with it comes as `noteEvent`.
fn begin(vm: &mut Vm, note: Note) -> Res {
    let w = world(vm);
    let Some(host) = HOST.get().filter(|_| w.notes.len() < MOST) else { return Ok(Value::Null) };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let inbox = Mutex::new(w.inbox.clone());
    let tell = move |e: Event| {
        let kind = match e {
            Event::Allowed { .. } => "shown",
            Event::Refused(_) => "failed",
            Event::Clicked => "clicked",
            Event::Ended(_) => "closed",
            _ => return,
        };
        let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Note(id, kind));
    };
    let Some(open) = host(&w.url, wanted(note), Arc::new(tell)) else { return Ok(Value::Null) };
    w.notes.insert(id, open);
    Ok(num(id as f64))
}

/// Asks the user.
fn ask(vm: &mut Vm, _: Call) -> Res {
    begin(vm, Note { ask: true, ..Default::default() })
}

/// `(title, text, silent, stays, picture)`: its number.
fn show(vm: &mut Vm, c: Call) -> Res {
    let n = note(vm, c, 0)?;
    begin(vm, n)
}

pub(super) fn happened(vm: &mut Vm, id: u64, kind: &'static str) {
    if !world(vm).notes.contains_key(&id) {
        return;
    }
    if matches!(kind, "failed" | "closed") {
        world(vm).notes.remove(&id);
    }
    vm.enter(|vm| {
        if let Err(e) = super::hook(vm, "noteEvent", &[num(id as f64), text_value(kind)]) {
            super::report(vm, e);
        }
    });
}

fn close(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0)? as u64;
    world(vm).notes.remove(&id);
    NOTHING
}

/// `(callback, registration, tag, all about it, title, text, silent, stays,
/// picture)`: one that belongs to a service worker. The callback learns
/// whether it is shown.
fn keep(vm: &mut Vm, c: Call) -> Res {
    let (registration, tag, about) = (number(vm, c, 1)? as u64, arg_text(vm, c, 2)?, arg_text(vm, c, 3)?);
    let n = note(vm, c, 4)?;
    let f = vm.arg(c, 0);
    let callback = vm.hold(f);
    let w = world(vm);
    let (engine, page, id) = (w.engine.clone(), w.url.clone(), NEXT.fetch_add(1, Ordering::Relaxed));
    let inbox = Mutex::new((Some(callback), w.inbox.clone()));
    let answer = move |ok: bool| {
        let mut l = inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(callback) = l.0.take() {
            let _ = l.1.send(Msg::Done(callback, Box::new(move |_| vec![Value::Bool(ok)])));
        }
    };
    let mine = |k: &Kept, page: &Url| k.registration == registration && k.page.origin() == page.origin();
    let too_many = kept().values().filter(|k| mine(k, &page)).count() >= MOST;
    let Some(host) = HOST.get().filter(|_| !too_many) else {
        answer(false);
        return NOTHING;
    };
    let (to, about_it) = (page.clone(), about.clone());
    let tell = move |e: Event| match e {
        Event::Allowed { .. } => answer(true),
        Event::Refused(_) => {
            answer(false);
            forget(id);
        }
        Event::Clicked | Event::Ended(_) => {
            let is_click = matches!(e, Event::Clicked);
            let (engine, to, about) = (engine.clone(), to.clone(), about_it.clone());
            let work = move || {
                engine.services.note(&engine, &to, registration, is_click, about);
                if !is_click {
                    forget(id);
                }
            };
            let _ = std::thread::Builder::new().name("note".into()).stack_size(256 << 10).spawn(work);
        }
        _ => {}
    };
    // One with the same mark takes the place of the old one.
    let old: Vec<u64> =
        kept().iter().filter(|(_, k)| !tag.is_empty() && k.tag == tag && mine(k, &page)).map(|(id, _)| *id).collect();
    old.into_iter().for_each(forget);
    if let Some(open) = host(&page, wanted(n), Arc::new(tell)) {
        kept().insert(id, Kept { page, registration, tag, about, _open: open });
    }
    NOTHING
}

/// The lock must be free again before anything is told that this ends it.
fn forget(id: u64) {
    let old = kept().remove(&id);
    drop(old);
}

/// `(registration)`: number and text of each one that is still shown.
fn list(vm: &mut Vm, c: Call) -> Res {
    let registration = number(vm, c, 0)? as u64;
    let page = world(vm).url.origin();
    let all: Vec<(u64, String)> = kept()
        .iter()
        .filter(|(_, k)| k.registration == registration && k.page.origin() == page)
        .map(|(id, k)| (*id, k.about.clone()))
        .collect();
    let all = all.into_iter().flat_map(|(id, about)| [num(id as f64), text_value(&about)]).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

/// `(number)`: ends one from the list, if it is of this site.
fn close_kept(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0)? as u64;
    let page = world(vm).url.origin();
    if kept().get(&id).is_some_and(|k| k.page.origin() == page) {
        forget(id);
    }
    NOTHING
}

/// `(address)`: opens a tab, if the user has just clicked on a notification.
fn visit(vm: &mut Vm, c: Call) -> Res {
    let to = arg_text(vm, c, 0)?;
    let page = world(vm).url.clone();
    let to = Url::parse(&to).ok().filter(|u| matches!(u.scheme(), "http" | "https"));
    let ok = to.zip(capture::VISIT.get()).is_some_and(|(to, v)| v(&page, &to));
    Ok(Value::Bool(ok))
}

/// `(file)`: its picture in the size of a notification, or `null`.
fn icon(vm: &mut Vm, c: Call) -> Res {
    let bytes = bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    let read = std::panic::AssertUnwindSafe(|| crate::image::ImageData::new(bytes)?.small(ICON));
    let Some(b) = std::panic::catch_unwind(read).ok().flatten() else { return Ok(Value::Null) };
    Ok(buffer(vm, b))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("noteMay", 0, may),
    ("noteAsk", 0, ask),
    ("noteShow", 5, show),
    ("noteClose", 1, close),
    ("noteKeep", 9, keep),
    ("noteList", 1, list),
    ("noteCloseKept", 1, close_kept),
    ("noteIcon", 1, icon),
    ("visit", 1, visit),
];
