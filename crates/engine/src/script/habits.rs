//! What a site's scripts used the last time. Of a large script only a small
//! part ever runs, and that is compiled at the first call. The next time other
//! threads can do this in advance, while the page is still being set up.

use crate::depot::{FileAnswer, FileCall};
use crate::fast::{FastHasher, HashMap};
use crate::store::Site;
use crate::{Engine, STACK_SIZE};
use fastshark_js::code::Code;
use std::collections::VecDeque;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

const FILE: &str = "habits";
const MAGIC: &[u8; 4] = b"FSh1";
/// Smaller scripts are not worth it.
const MIN_LENGTH: usize = 1_000;
const MAX_FUNCTIONS: usize = 30_000;
/// Some sites are made of hundreds of small ones.
const MAX_SCRIPTS: usize = 1000;
const MAX_FILE: usize = 2 << 20;
/// Threads that compile in advance.
const HELPERS: usize = 2;

type Known = Vec<(u64, Vec<u32>)>;

/// What is known about the scripts of a site.
#[derive(Default)]
pub struct Habits {
    /// The files that were read already, by origin.
    known: Mutex<HashMap<String, Arc<Known>>>,
    /// Scripts in use, for origins that somebody watches.
    watched: Mutex<HashMap<String, Vec<Weak<Code>>>>,
    /// What is to be done in advance, and how many threads are at it.
    work: Mutex<(VecDeque<Work>, usize)>,
}

type Work = Box<dyn FnOnce() + Send>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Only the same script has its functions at the same places.
fn number_of(code: &Code) -> u64 {
    code.source.number(|text| {
        let mut h = FastHasher::default();
        h.write(code.source.name.as_bytes());
        h.write(text.as_bytes());
        h.finish()
    })
}

fn is_large(code: &Code) -> bool {
    code.source.len() >= MIN_LENGTH
}

impl Habits {
    /// Does something on another thread, after what was there before.
    fn later(site: &Arc<Site>, work: Work) {
        let mut all = lock(&site.habits.work);
        all.0.push_back(work);
        if all.1 >= HELPERS {
            return;
        }
        all.1 += 1;
        drop(all);
        let mine = site.clone();
        let run = move || {
            loop {
                let mut all = lock(&mine.habits.work);
                let Some(work) = all.0.pop_front() else {
                    all.1 -= 1;
                    return;
                };
                drop(all);
                work();
            }
        };
        if std::thread::Builder::new().name("prepare".into()).stack_size(STACK_SIZE).spawn(run).is_err() {
            lock(&site.habits.work).1 -= 1;
        }
    }

    fn of(&self, engine: &Engine, origin: &str) -> Arc<Known> {
        let mut all = lock(&self.known);
        if let Some(k) = all.get(origin) {
            return k.clone();
        }
        let read = FileCall::Read { name: FILE.into(), from: 0, length: MAX_FILE as u64 };
        let known = match engine.depot.call(origin, FileCall::Length(FILE.into())) {
            FileAnswer::Number(1..) => match engine.depot.call(origin, read) {
                FileAnswer::Bytes(b) => unpack(&b).unwrap_or_default(),
                _ => Known::new(),
            },
            _ => Known::new(),
        };
        let known = Arc::new(known);
        all.insert(origin.into(), known.clone());
        known
    }
}

/// Compiles what `code` needed the last time, on another thread, and finds out
/// what it needs now.
pub fn prepare(engine: &Engine, site: &Arc<Site>, origin: String, code: &Arc<Code>) {
    let Some(engine) = engine.me().filter(|_| is_large(code)) else { return };
    watch(&engine, site, &origin, code);
    let (of, code) = (Arc::downgrade(site), Arc::downgrade(code));
    let work = move || {
        let Some(site) = of.upgrade() else { return };
        let known = site.habits.of(&engine, &origin);
        let Some(code) = code.upgrade().filter(|_| !known.is_empty()) else { return };
        let n = number_of(&code);
        if let Some((_, starts)) = known.iter().find(|k| k.0 == n) {
            // Without another owner nobody wants it any more.
            code.prepare(starts, || Arc::strong_count(&code) > 1);
        }
    };
    Habits::later(site, Box::new(work));
}

/// Looks after a while, and once more later, what the scripts of an origin
/// used until then.
fn watch(engine: &Arc<Engine>, site: &Arc<Site>, origin: &str, code: &Arc<Code>) {
    let mut all = lock(&site.habits.watched);
    let is_new = !all.contains_key(origin);
    let codes = all.entry(origin.into()).or_default();
    let code = Arc::downgrade(code);
    if !codes.iter().any(|c| c.ptr_eq(&code)) {
        codes.push(code);
    }
    drop(all);
    if !is_new {
        return;
    }
    let (engine, site, origin) = (Arc::downgrade(engine), Arc::downgrade(site), origin.to_string());
    let work = move || {
        for wait in [4, 12, 45] {
            std::thread::sleep(Duration::from_secs(wait));
            let (Some(engine), Some(site)) = (engine.upgrade(), site.upgrade()) else { return };
            learn(&engine, &site, &origin);
        }
        if let Some(site) = site.upgrade() {
            lock(&site.habits.watched).remove(&origin);
        }
    };
    let _ = std::thread::Builder::new().name("learn".into()).stack_size(1 << 20).spawn(work);
}

/// Remembers what the scripts of an origin used so far.
fn learn(engine: &Engine, site: &Site, origin: &str) {
    let codes: Vec<_> =
        lock(&site.habits.watched).get(origin).into_iter().flatten().filter_map(Weak::upgrade).collect();
    let old = site.habits.of(engine, origin);
    let mut new = Known::new();
    for c in codes {
        let (n, used) = (number_of(&c), c.used());
        if !used.is_empty() && new.iter().all(|k| k.0 != n) {
            let before = old.iter().find(|k| k.0 == n).map_or(&[][..], |k| &k.1);
            new.push((n, merged(used, before)));
        }
    }
    if new.iter().all(|k| old.contains(k)) {
        return;
    }
    let others: Vec<_> = old.iter().filter(|k| new.iter().all(|n| n.0 != k.0)).cloned().collect();
    new.extend(others);
    let bytes = pack(&mut new);
    engine.depot.call(origin, FileCall::Replace(FILE.into(), bytes));
    lock(&site.habits.known).insert(origin.into(), Arc::new(new));
}

/// What was needed now, then what was needed only earlier.
fn merged(mut now: Vec<u32>, before: &[u32]) -> Vec<u32> {
    let known: crate::fast::HashSet<u32> = now.iter().copied().collect();
    now.extend(before.iter().filter(|b| !known.contains(b)));
    now.truncate(MAX_FUNCTIONS);
    now
}

/// Leaves out the last scripts if there are too many.
fn pack(all: &mut Known) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    all.truncate(MAX_SCRIPTS);
    let mut fit = 0;
    for (n, starts) in all.iter() {
        let mut part = n.to_le_bytes().to_vec();
        part.extend((starts.len() as u32).to_le_bytes());
        let mut last = 0i64;
        for s in starts {
            // Neighbours are often used together.
            let d = i64::from(*s) - last;
            last = i64::from(*s);
            let mut v = ((d << 1) ^ (d >> 63)) as u64;
            while v >= 128 {
                part.push(v as u8 | 128);
                v >>= 7;
            }
            part.push(v as u8);
        }
        if out.len() + part.len() > MAX_FILE {
            break;
        }
        out.extend(part);
        fit += 1;
    }
    all.truncate(fit);
    out
}

fn unpack(bytes: &[u8]) -> Option<Known> {
    let mut b = bytes.strip_prefix(MAGIC)?;
    let mut out = Known::new();
    while !b.is_empty() && out.len() < MAX_SCRIPTS {
        let (n, rest) = b.split_first_chunk::<8>()?;
        let (count, rest) = rest.split_first_chunk::<4>()?;
        b = rest;
        let count = u32::from_le_bytes(*count) as usize;
        if count > MAX_FUNCTIONS {
            return None;
        }
        let (mut starts, mut last) = (Vec::new(), 0i64);
        for _ in 0..count {
            let mut v = 0u64;
            for shift in (0..42).step_by(7) {
                let (first, rest) = b.split_first()?;
                b = rest;
                v |= u64::from(first & 127) << shift;
                if first & 128 == 0 {
                    break;
                }
            }
            last += (v >> 1) as i64 ^ -((v & 1) as i64);
            starts.push(u32::try_from(last).ok()?);
        }
        out.push((u64::from_le_bytes(*n), starts));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing() {
        let mut all = vec![(7, vec![5, 3, 70_000, u32::MAX, 0]), (9, vec![]), (u64::MAX, vec![1; 300])];
        let bytes = pack(&mut all);
        assert_eq!(unpack(&bytes), Some(all));
        // Damage only means to know nothing.
        for i in 0..bytes.len() {
            let _ = unpack(&bytes[..i]);
            for v in [0, 1, 127, 128, 255] {
                let mut b = bytes.clone();
                b[i] = v;
                let _ = unpack(&b);
            }
        }
    }

    #[test]
    fn what_was_used_is_compiled_first() {
        // Short functions are compiled at once.
        let long = "let x = [1, 2, 3].map(v => v + 1);".repeat(600).replace("let x", "globalThis.x");
        let inner = format!("function d(){{{long}}}");
        let text =
            format!("function a(){{{inner};{long};return d}} function b(){{{long}}} function c(){{{long}}} a()()");
        let compiled = || crate::script::load::compile("x", &text, false).expect("code");
        let (first, second) = (compiled(), compiled());
        let mut vm = fastshark_js::vm::Vm::new();
        vm.run_code(&first).expect("runs");
        let used = first.used();
        assert_eq!((used.len(), second.used().len()), (2, 0));
        second.prepare(&used, || true);
        let ready = |c: &Code| c.lazy.as_ref().is_some_and(|l| l.full.get().is_some());
        assert_eq!(second.children.iter().map(|c| ready(c)).collect::<Vec<_>>(), [true, false, false]);
        assert!(merged(vec![1, 2], &[2, 3]) == [1, 2, 3]);

        // The same by way of the file, as when the program starts again.
        let engine = Engine::new(1 << 20).shared();
        let url = crate::Url::parse("https://a.hu/").expect("url");
        let site = engine.store.site(&url);
        prepare(&engine, &site, "https://a.hu".into(), &first);
        learn(&engine, &site, "https://a.hu");
        drop(site);
        let (site, third) = (engine.store.site(&url), compiled());
        prepare(&engine, &site, "https://a.hu".into(), &third);
        let start = std::time::Instant::now();
        while !ready(&third.children[0]) && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(third.children.iter().map(|c| ready(c)).collect::<Vec<_>>(), [true, false, false]);
    }
}
