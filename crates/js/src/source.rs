//! The text of a script. It is needed to read functions when they are called
//! for the first time, and for what they look like; a minute later hardly
//! anybody asks for it any more. So large ones are packed then, and only the
//! part that somebody wants is unpacked again.

use crate::gauge::{self, Gauge};
use flate2::{Compression, Decompress, FlushDecompress, write::DeflateEncoder};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

/// Smaller ones are not worth it.
const LARGE: usize = 128 << 10;
/// Packed apart from each other, in bytes of the text.
const PIECE: usize = 64 << 10;
/// Something after the end of a function may be looked at as well.
const MORE: usize = 4 << 10;
const REST: Duration = Duration::from_secs(60);
/// Whoever asks so often gets all of it back.
const OFTEN: u32 = 40;
const MARK: usize = 4096;

#[derive(Debug)]
pub struct Source {
    pub name: String,
    /// It belongs to the browser and not to a page. Its functions cannot be
    /// constructed, like native ones, unless their names begin like a class.
    pub is_platform: bool,
    len: usize,
    /// Missing while it is only there packed.
    text: Mutex<Option<Arc<str>>>,
    packed: OnceLock<Packed>,
    /// Seconds of `now` when it was wanted last, and how often since it was
    /// packed.
    used: AtomicU32,
    asked: AtomicU32,
    gauge: Gauge,
    /// See `number`.
    number: OnceLock<u64>,
    /// Where lines start, once somebody asked.
    lines: OnceLock<Vec<u32>>,
    /// The number of characters before every so many bytes. All of a program
    /// can be on one line.
    marks: OnceLock<Vec<u32>>,
}

/// All of a text, or a part of it with nothing around.
pub enum Text {
    Whole(Arc<str>),
    Part(String),
}

impl std::ops::Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        match self {
            Text::Whole(t) => t,
            Text::Part(t) => t,
        }
    }
}

#[derive(Debug)]
struct Packed {
    /// Where each piece begins, which is never inside of a character.
    starts: Vec<u32>,
    pieces: Vec<Box<[u8]>>,
}

impl Packed {
    fn new(text: &str) -> Option<Packed> {
        let (mut starts, mut pieces, mut at) = (Vec::new(), Vec::new(), 0);
        while at < text.len() {
            let mut end = (at + PIECE).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let mut w = DeflateEncoder::new(Vec::new(), Compression::fast());
            w.write_all(&text.as_bytes()[at..end]).ok()?;
            starts.push(at as u32);
            pieces.push(w.finish().ok()?.into_boxed_slice());
            at = end;
        }
        Some(Packed { starts, pieces })
    }

    /// Puts the pieces around this part where they belong. The rest of `out`
    /// stays as it is.
    fn unpack(&self, (from, to): (usize, usize), out: &mut [u8]) -> Option<()> {
        let first = self.starts.partition_point(|s| *s as usize <= from).saturating_sub(1);
        for (i, p) in self.pieces.iter().enumerate().skip(first) {
            let start = self.starts[i] as usize;
            if start >= to {
                break;
            }
            let end = self.starts.get(i + 1).map_or(out.len(), |s| *s as usize);
            let mut d = Decompress::new(false);
            d.decompress(p, &mut out[start..end], FlushDecompress::Finish).ok()?;
            if d.total_out() as usize != end - start {
                return None;
            }
        }
        Some(())
    }
}

/// Seconds since something.
fn now() -> u32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs() as u32
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Large ones that are not packed, and whether somebody looks after them.
static OPEN: Mutex<Vec<Weak<Source>>> = Mutex::new(Vec::new());
static WATCHED: AtomicBool = AtomicBool::new(false);

fn watch(s: &Arc<Source>) {
    lock(&OPEN).push(Arc::downgrade(s));
    if !WATCHED.swap(true, Ordering::Relaxed) {
        let started = std::thread::Builder::new().name("rest".into()).stack_size(256 << 10).spawn(|| {
            loop {
                std::thread::sleep(REST / 4);
                if !look(REST) {
                    return;
                }
            }
        });
        if started.is_err() {
            WATCHED.store(false, Ordering::Relaxed);
        }
    }
}

/// Packs what nobody has wanted for so long. Returns whether there is more.
fn look(rest: Duration) -> bool {
    let all = std::mem::take(&mut *lock(&OPEN));
    let mut left = Vec::new();
    for w in all {
        let Some(s) = w.upgrade() else { continue };
        if now().saturating_sub(s.used.load(Ordering::Relaxed)) < rest.as_secs() as u32 || !s.pack() {
            left.push(w);
        }
    }
    let mut open = lock(&OPEN);
    open.append(&mut left);
    if open.is_empty() {
        WATCHED.store(false, Ordering::Relaxed);
    }
    !open.is_empty()
}

impl Source {
    pub fn new(name: &str, text: &str) -> Arc<Source> {
        Source::made(name, text, false)
    }

    /// Source of the browser itself.
    pub fn platform(name: &str, text: &str) -> Arc<Source> {
        Source::made(name, text, true)
    }

    fn made(name: &str, text: &str, is_platform: bool) -> Arc<Source> {
        let s = Arc::new(Source {
            name: name.into(),
            is_platform,
            len: text.len(),
            text: Mutex::new(Some(text.into())),
            packed: OnceLock::new(),
            used: AtomicU32::new(now()),
            asked: AtomicU32::new(0),
            gauge: Gauge::new(&gauge::SOURCES),
            number: OnceLock::new(),
            lines: OnceLock::new(),
            marks: OnceLock::new(),
        });
        s.gauge.set(text.len());
        if text.len() >= LARGE {
            watch(&s);
        }
        s
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// What somebody makes of the text, which is asked for only once.
    pub fn number(self: &Arc<Source>, make: impl FnOnce(&str) -> u64) -> u64 {
        *self.number.get_or_init(|| make(&self.text()))
    }

    /// All of it.
    pub fn text(self: &Arc<Source>) -> Arc<str> {
        self.used.store(now(), Ordering::Relaxed);
        if let Some(t) = &*lock(&self.text) {
            return t.clone();
        }
        let all: Arc<str> = self.unpacked(0, self.len).into();
        self.asked.store(0, Ordering::Relaxed);
        *lock(&self.text) = Some(all.clone());
        self.gauge.set(self.len + self.packed_bytes());
        watch(self);
        all
    }

    /// The text with at least this part of it; everything else may be missing,
    /// but what there is lies at its place.
    pub fn around(self: &Arc<Source>, from: usize, to: usize) -> Text {
        if let Some(t) = &*lock(&self.text) {
            self.used.store(now(), Ordering::Relaxed);
            return Text::Whole(t.clone());
        }
        if self.asked.fetch_add(1, Ordering::Relaxed) > OFTEN {
            return Text::Whole(self.text());
        }
        Text::Part(self.unpacked(from, (to + MORE).min(self.len)))
    }

    fn unpacked(&self, from: usize, to: usize) -> String {
        // Pages that nobody writes to take no memory.
        let mut out = vec![0u8; self.len];
        let done = self.packed.get().and_then(|p| p.unpack((from, to), &mut out));
        debug_assert!(done.is_some());
        // SAFETY: each piece is a part of a text, from one character to another,
        // at the place it had there, and between them there are zeros.
        if done.is_some() { unsafe { String::from_utf8_unchecked(out) } } else { String::new() }
    }

    fn packed_bytes(&self) -> usize {
        self.packed.get().map_or(0, |p| p.pieces.iter().map(|p| p.len()).sum())
    }

    /// Returns whether only the packed text is left.
    fn pack(&self) -> bool {
        let Some(text) = lock(&self.text).clone() else { return true };
        if self.packed.get().is_none() {
            // Errors say where they are.
            self.all_lines(&text);
            self.all_marks(&text);
            let Some(p) = Packed::new(&text) else { return false };
            let _ = self.packed.set(p);
        }
        self.asked.store(0, Ordering::Relaxed);
        *lock(&self.text) = None;
        self.gauge.set(self.packed_bytes());
        true
    }

    fn all_lines(&self, text: &str) -> &Vec<u32> {
        self.lines.get_or_init(|| {
            let ends = memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i as u32 + 1);
            std::iter::once(0).chain(ends).collect()
        })
    }

    fn all_marks(&self, text: &str) -> &Vec<u32> {
        self.marks.get_or_init(|| {
            let before = |n: &mut u32, b| Some(std::mem::replace(n, *n + count(b) as u32));
            text.as_bytes().chunks(MARK).scan(0, before).collect()
        })
    }

    /// Line and column, from 1.
    pub fn place(self: &Arc<Source>, pos: u32) -> (usize, usize) {
        let lines = match self.lines.get() {
            Some(l) => l,
            None => self.all_lines(&self.text()),
        };
        let line = lines.partition_point(|l| *l <= pos);
        let start = lines[line - 1] as usize;
        (line, self.characters(pos as usize) - self.characters(start) + 1)
    }

    /// How many characters begin before this byte.
    fn characters(self: &Arc<Source>, at: usize) -> usize {
        let marks = match self.marks.get() {
            Some(m) => m,
            None => self.all_marks(&self.text()),
        };
        let at = at.min(self.len);
        let from = at / MARK * MARK;
        let rest = || count(&self.around(from, at).as_bytes()[from..at]);
        marks.get(at / MARK).map_or_else(|| count(self.text().as_bytes()), |n| *n as usize + rest())
    }
}

fn count(b: &[u8]) -> usize {
    b.iter().filter(|b| **b & 0xC0 != 0x80).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing() {
        let text: String = (0..30_000).map(|i| format!("function ű{i}(a) {{ return a + {i} }}\n")).collect();
        let s = Source::new("x", &text);
        let places: Vec<u32> = (0..60).map(|i| (i * 17_321) % text.len() as u32).collect();
        let before: Vec<_> = places.iter().map(|p| s.place(*p)).collect();
        assert!(s.pack() && lock(&s.text).is_none());
        let small: usize = s.packed.get().expect("packed").pieces.iter().map(|p| p.len()).sum();
        assert!(small < text.len() / 3);
        let at = text.find("ű20000").expect("a name");
        let part = s.around(at, at + 30);
        assert!(part.len() == text.len() && part.as_bytes()[at..at + 40] == text.as_bytes()[at..at + 40]);
        assert!(part.as_bytes()[..1000].iter().all(|b| *b == 0) && lock(&s.text).is_none());
        // The end is not behind the end.
        assert!(s.around(text.len() - 5, text.len()).ends_with("}\n"));
        assert_eq!(places.iter().map(|p| s.place(*p)).collect::<Vec<_>>(), before);
        // Whoever asks often gets everything, and it can rest again.
        assert!(lock(&s.text).is_some() && *s.text() == *text && s.pack() && *s.text() == *text);
    }

    /// Functions that are called for the first time after that.
    #[test]
    fn late_functions() {
        let filler = "x => x + 1;\n".repeat(20_000);
        let f = "function f(a) { const s = `${a}é`; return s + (b => b * 2)(21) + /x/.source }";
        let text = format!("{filler}{f}\n'a very long text {}'; {filler} f", "é'".replace('\'', "").repeat(9000));
        let mut vm = crate::vm::Vm::new();
        let f = vm.run_script("x", &text).unwrap_or_else(|_| panic!("script"));
        let kind = vm.heap.kind(f.as_obj().expect("a function"));
        let crate::object::Kind::Function(c) = kind else { panic!("no function") };
        let source = c.code.code.source.clone();
        assert!(source.pack());
        let args = [crate::value::Value::Num(1.0)];
        let got = vm.call(&f, crate::value::Value::Undefined, &args).unwrap_or_else(|_| panic!("call"));
        assert_eq!(vm.display(&got), "1é42x");
        assert!(lock(&source.text).is_none());
    }
}
