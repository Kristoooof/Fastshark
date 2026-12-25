//! What a site's scripts used the last time. Of a large script only a small
//! part ever runs, and that is compiled at the first call. The next time other
//! threads can do this in advance, while the page is still being set up.

use crate::depot::{FileAnswer, FileCall};
use crate::fast::{FastHasher, HashMap};
use crate::store::Site;
use crate::{Engine, STACK_SIZE};
use fastshark_js::code::Code;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const FILE: &str = "habits";
const MAGIC: &[u8; 4] = b"FSh1";
/// Smaller scripts are not worth it.
const MIN_LENGTH: usize = 30_000;
const MAX_FUNCTIONS: usize = 30_000;
const MAX_SCRIPTS: usize = 60;
const MAX_FILE: usize = 1 << 20;

type Known = Vec<(u64, Vec<u32>)>;

/// The files that were read already, by origin.
#[derive(Default)]
pub struct Habits(Mutex<HashMap<String, Arc<Known>>>);

/// Only the same script has its functions at the same places.
fn number_of(code: &Code) -> u64 {
    let mut h = FastHasher::default();
    h.write(code.source.name.as_bytes());
    h.write(code.source.text.as_bytes());
    h.finish()
}

fn is_large(code: &Code) -> bool {
    code.source.text.len() >= MIN_LENGTH
}

impl Habits {
    fn of(&self, engine: &Engine, origin: &str) -> Arc<Known> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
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

/// Compiles what `code` needed the last time, on another thread.
pub fn prepare(engine: &Engine, site: &Arc<Site>, origin: String, code: &Arc<Code>) {
    let Some(engine) = engine.me().filter(|_| is_large(code)) else { return };
    let (site, code) = (site.clone(), Arc::downgrade(code));
    let work = move || {
        let known = site.habits.of(&engine, &origin);
        let Some(code) = code.upgrade().filter(|_| !known.is_empty()) else { return };
        let n = number_of(&code);
        if let Some((_, starts)) = known.iter().find(|k| k.0 == n) {
            // Without another owner nobody wants it any more.
            code.prepare(starts, || Arc::strong_count(&code) > 1);
        }
    };
    let _ = std::thread::Builder::new().name("prepare".into()).stack_size(STACK_SIZE).spawn(work);
}

/// Remembers a while from now what these scripts used until then.
pub fn learn(engine: &Engine, site: &Arc<Site>, origin: String, codes: &[Arc<Code>]) {
    let codes: Vec<_> = codes.iter().filter(|c| is_large(c)).map(Arc::downgrade).collect();
    let Some(engine) = engine.me().filter(|_| !codes.is_empty()) else { return };
    let site = Arc::downgrade(site);
    let work = move || {
        for wait in [6, 50] {
            std::thread::sleep(Duration::from_secs(wait));
            let Some(site) = site.upgrade() else { return };
            let old = site.habits.of(&engine, &origin);
            let mut new = Known::new();
            for c in codes.iter().filter_map(std::sync::Weak::upgrade) {
                let (n, used) = (number_of(&c), c.used());
                if !used.is_empty() && new.iter().all(|k| k.0 != n) {
                    let before = old.iter().find(|k| k.0 == n).map_or(&[][..], |k| &k.1);
                    new.push((n, merged(used, before)));
                }
            }
            let is_new = new.iter().any(|k| !old.contains(k));
            new.extend(old.iter().filter(|k| new.iter().all(|n| n.0 != k.0)).cloned().collect::<Vec<_>>());
            if is_new {
                let bytes = pack(&mut new);
                engine.depot.call(&origin, FileCall::Replace(FILE.into(), bytes));
                site.habits.0.lock().unwrap_or_else(PoisonError::into_inner).insert(origin.clone(), Arc::new(new));
            }
        }
    };
    let _ = std::thread::Builder::new().name("learn".into()).stack_size(1 << 20).spawn(work);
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
        let long = "let x = [1, 2, 3].map(v => v + 1);".repeat(300).replace("let x", "globalThis.x");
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
    }
}
