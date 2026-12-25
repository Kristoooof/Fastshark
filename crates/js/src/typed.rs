//! `ArrayBuffer`, its shared kind, and the typed views of both.

use crate::bigint::BigInt;
use crate::heap::Flags;
use crate::object::*;
use crate::realm::k;
use crate::value::{Obj, Value};
use crate::vm::Vm;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub const MAX_BYTES: usize = 1 << 30;

fn half_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (e, m) = (h >> 10 & 31, f64::from(h & 1023));
    sign * match e {
        0 => m * 2f64.powi(-24),
        31 if m == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1024.0 + m) * 2f64.powi(i32::from(e) - 25),
    }
}

/// Rounds once, halves to even.
pub fn f64_to_half(n: f64) -> u16 {
    let sign = if n.is_sign_negative() { 0x8000 } else { 0 };
    let a = n.abs();
    if n.is_nan() {
        return 0x7E00;
    }
    if a >= 65520.0 {
        return sign | 0x7C00;
    }
    if a < 2f64.powi(-14) {
        // Too small for a full mantissa. Rounding up may still reach it.
        return sign | (a * 2f64.powi(24)).round_ties_even() as u16;
    }
    let e = (a.to_bits() >> 52) as i32 - 1023;
    let m = (a * 2f64.powi(10 - e)).round_ties_even() as u32;
    // 2048 carries over into the exponent by itself.
    sign | (((e + 14) as u32) * 1024 + m) as u16
}

pub fn round_to_half(n: f64) -> f64 {
    if n == 0.0 { n } else { half_to_f64(f64_to_half(n)) }
}

pub fn read(b: &[u8], e: Element, little: bool) -> Value {
    let mut a = [0; 8];
    let size = e.size();
    a[..size].copy_from_slice(&b[..size]);
    if !little {
        a[..size].reverse();
    }
    from_bits(u64::from_le_bytes(a), e)
}

fn from_bits(v: u64, e: Element) -> Value {
    Value::Num(match e {
        Element::I8 => f64::from(v as i8),
        Element::U8 | Element::U8Clamped => f64::from(v as u8),
        Element::I16 => f64::from(v as i16),
        Element::U16 => f64::from(v as u16),
        Element::I32 => f64::from(v as i32),
        Element::U32 => f64::from(v as u32),
        Element::F16 => half_to_f64(v as u16),
        Element::F32 => f64::from(f32::from_bits(v as u32)),
        Element::F64 => f64::from_bits(v),
        Element::I64 => return Value::BigInt(Rc::new(BigInt::from_i64(v as i64))),
        Element::U64 => return Value::BigInt(Rc::new(BigInt::from_u64(v))),
    })
}

/// The value must already be a number, or a big integer for 64 bit types.
fn to_bits(e: Element, v: &Value) -> u64 {
    if let Value::BigInt(b) = v {
        return b.low_u64();
    }
    let n = if let Value::Num(n) = v { *n } else { 0.0 };
    let int = || crate::convert::to_int32(n);
    match e {
        Element::I8 | Element::U8 => u64::from(int() as u8),
        // Rounds halves to even, and keeps to the range.
        Element::U8Clamped => u64::from(n.clamp(0.0, 255.0).round_ties_even() as u8),
        Element::I16 | Element::U16 => u64::from(int() as u16),
        Element::I32 | Element::U32 => u64::from(int() as u32),
        Element::F16 => u64::from(f64_to_half(n)),
        Element::F32 => u64::from((n as f32).to_bits()),
        Element::F64 => n.to_bits(),
        Element::I64 | Element::U64 => 0,
    }
}

pub fn write(b: &mut [u8], e: Element, v: &Value, little: bool) {
    let mut out = to_bits(e, v).to_le_bytes();
    let size = e.size();
    if !little {
        out[..size].reverse();
    }
    b[..size].copy_from_slice(&out[..size]);
}

// ---- Shared memory ----

/// The bytes of a `SharedArrayBuffer`, which several threads may use at once.
pub struct Shared {
    /// As much as it may ever need.
    data: Box<[AtomicU64]>,
    len: AtomicUsize,
    pub max: Option<usize>,
    /// Held while an operation of `Atomics` runs.
    order: Mutex<Vec<Waiter>>,
}

struct Waiter {
    at: usize,
    state: Arc<Wait>,
}

/// Somebody who sleeps until `Atomics.notify`.
#[derive(Default)]
pub struct Wait {
    woken: Mutex<bool>,
    changed: Condvar,
}

/// `Atomics.waitAsync` that has not ended yet.
pub struct AsyncWait {
    pub promise: Obj,
    memory: Arc<Shared>,
    state: Arc<Wait>,
    until: Option<Instant>,
}

impl Shared {
    pub fn new(len: usize, max: Option<usize>) -> Arc<Shared> {
        let words = max.unwrap_or(len).div_ceil(8);
        let data = std::iter::repeat_with(AtomicU64::default).take(words).collect();
        Arc::new(Shared { data, len: AtomicUsize::new(len), max, order: Mutex::default() })
    }

    pub fn len(&self) -> usize {
        self.len.load(Ordering::SeqCst)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn size(&self) -> usize {
        self.data.len() * 8
    }

    /// Never shrinks.
    fn grow(&self, len: usize) -> bool {
        let _order = self.lock();
        let fits = len >= self.len() && self.max.is_some_and(|m| len <= m);
        if fits {
            self.len.store(len, Ordering::SeqCst);
        }
        fits
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Waiter>> {
        self.order.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The address of `size` bytes, if they exist.
    fn place(&self, at: usize, size: usize) -> Option<*mut u8> {
        let end = at.checked_add(size)?;
        // The memory is never moved, and `AtomicU64` allows changes.
        (end <= self.data.len() * 8).then(|| self.data.as_ptr().cast::<u8>().cast_mut().wrapping_add(at))
    }

    fn read(&self, at: usize, size: usize) -> Option<u64> {
        let p = self.place(at, size)?;
        let whole = at.is_multiple_of(size);
        // SAFETY: `place` has checked the range, the address is a multiple of
        // the size, and all threads only use atomic operations on it.
        Some(unsafe {
            match size {
                1 => u64::from(AtomicU8::from_ptr(p).load(Ordering::SeqCst)),
                2 if whole => u64::from(AtomicU16::from_ptr(p.cast()).load(Ordering::SeqCst)),
                4 if whole => u64::from(AtomicU32::from_ptr(p.cast()).load(Ordering::SeqCst)),
                8 if whole => AtomicU64::from_ptr(p.cast()).load(Ordering::SeqCst),
                _ => (0..size).map(|i| u64::from(AtomicU8::from_ptr(p.add(i)).load(Ordering::SeqCst)) << (8 * i)).sum(),
            }
        })
    }

    fn write(&self, at: usize, size: usize, v: u64) {
        let Some(p) = self.place(at, size) else { return };
        let whole = at.is_multiple_of(size);
        // SAFETY: as in `read`.
        unsafe {
            match size {
                1 => AtomicU8::from_ptr(p).store(v as u8, Ordering::SeqCst),
                2 if whole => AtomicU16::from_ptr(p.cast()).store(v as u16, Ordering::SeqCst),
                4 if whole => AtomicU32::from_ptr(p.cast()).store(v as u32, Ordering::SeqCst),
                8 if whole => AtomicU64::from_ptr(p.cast()).store(v, Ordering::SeqCst),
                _ => (0..size).for_each(|i| AtomicU8::from_ptr(p.add(i)).store((v >> (8 * i)) as u8, Ordering::SeqCst)),
            }
        }
    }

    /// Wakes up to `count` that sleep at `at`.
    pub fn notify(&self, at: usize, count: f64) -> usize {
        let mut all = self.lock();
        let mut n = 0;
        all.retain(|w| {
            let hit = w.at == at && (n as f64) < count;
            if hit {
                n += 1;
                *w.state.woken.lock().unwrap_or_else(PoisonError::into_inner) = true;
                w.state.changed.notify_all();
            }
            !hit
        });
        n
    }

    /// Begins to wait, unless the value there is another one.
    fn enqueue(&self, at: usize, size: usize, want: u64) -> Option<Arc<Wait>> {
        let mut all = self.lock();
        if self.read(at, size) != Some(want) {
            return None;
        }
        let state = Arc::new(Wait::default());
        all.push(Waiter { at, state: state.clone() });
        Some(state)
    }

    /// Whether it was woken before it gave up.
    fn give_up(&self, w: &Arc<Wait>) -> bool {
        let mut all = self.lock();
        let before = all.len();
        all.retain(|x| !Arc::ptr_eq(&x.state, w));
        all.len() == before
    }
}

// ---- Views ----

/// A typed array or `DataView` as it is now.
#[derive(Clone, Copy)]
pub struct View {
    pub o: Obj,
    pub buffer: Obj,
    pub e: Element,
    pub offset: usize,
    pub len: usize,
}

impl Vm {
    /// Length of a buffer; `None` if its content went somewhere else.
    pub fn buffer_len(&self, buffer: Obj) -> Option<usize> {
        match self.heap.kind(buffer) {
            Kind::Buffer(b) if b.is_empty() && self.is_detached(buffer) => None,
            Kind::Buffer(b) => Some(b.len()),
            Kind::Shared(s) => Some(s.len()),
            _ => None,
        }
    }

    pub fn is_detached(&self, buffer: Obj) -> bool {
        matches!(self.heap.find(buffer, k::SPARSE).map(|s| s.value), Some(Value::Null | Value::Undefined))
    }

    /// Whether it could change its length, even if its content is gone.
    pub fn is_resizable(&self, buffer: Obj) -> bool {
        matches!(self.heap.find(buffer, k::SPARSE).map(|s| s.value), Some(Value::Num(_) | Value::Undefined))
    }

    /// How far a buffer may grow, if it may.
    pub fn buffer_max(&self, buffer: Obj) -> Option<usize> {
        match (self.heap.kind(buffer), self.heap.find(buffer, k::SPARSE).map(|s| s.value)) {
            (Kind::Buffer(_), Some(Value::Num(n))) => Some(n as usize),
            (Kind::Shared(s), _) => s.max,
            _ => None,
        }
    }

    pub fn set_buffer_max(&mut self, buffer: Obj, max: usize) {
        self.heap.put(buffer, k::SPARSE, Value::from(max), Flags::NONE);
    }

    /// Nobody can take the content of this buffer away, as it is the memory of
    /// a module.
    pub(crate) fn fix_buffer(&mut self, buffer: Obj) {
        self.heap.put(buffer, k::SPARSE, Value::Bool(true), Flags::NONE);
    }

    pub fn is_fixed_buffer(&self, buffer: Obj) -> bool {
        matches!(self.heap.find(buffer, k::SPARSE).map(|s| s.value), Some(Value::Bool(_)))
    }

    /// Only the module itself may do that.
    pub(crate) fn release_buffer(&mut self, buffer: Obj) -> crate::wasm::guard::Bytes {
        self.heap.put(buffer, k::SPARSE, Value::Null, Flags::NONE);
        let Kind::Buffer(b) = self.heap.kind_mut(buffer) else { return Default::default() };
        std::mem::take(b)
    }

    /// Takes the content of a buffer away.
    pub fn detach(&mut self, buffer: Obj) -> Vec<u8> {
        let mark = if self.is_resizable(buffer) { Value::Undefined } else { Value::Null };
        let Kind::Buffer(b) = self.heap.kind_mut(buffer) else { return Vec::new() };
        let b = std::mem::take(b).into_vec();
        self.heap.put(buffer, k::SPARSE, mark, Flags::NONE);
        b
    }

    pub fn resize(&mut self, buffer: Obj, len: usize) -> bool {
        match self.heap.kind_mut(buffer) {
            Kind::Buffer(b) => {
                b.resize(len, 0);
                true
            }
            Kind::Shared(s) => s.grow(len),
            _ => false,
        }
    }

    /// `None` for other objects, and if the buffer has become too short.
    pub fn view(&self, o: Obj) -> Option<View> {
        let (Kind::Typed(t) | Kind::DataView(t)) = self.heap.kind(o) else { return None };
        let have = self.buffer_len(t.buffer)?.checked_sub(t.offset)?;
        let size = t.element.size();
        let len = match t.declared {
            Some(n) if n * size <= have => n,
            Some(_) => return None,
            None => have / size,
        };
        Some(View { o, buffer: t.buffer, e: t.element, offset: t.offset, len })
    }

    /// The object of a view, whose length may change with that of the buffer.
    pub fn new_view(&self, buffer: Obj, element: Element, offset: usize, declared: Option<usize>) -> Box<Typed> {
        // Machine code only knows views that keep their length.
        let fixed = self.buffer_max(buffer).is_none() && matches!(self.heap.kind(buffer), Kind::Buffer(_));
        let length = declared.filter(|_| fixed).unwrap_or(0);
        Box::new(Typed { buffer, element, offset, length, declared })
    }

    /// Buffer, type, offset and length of a typed array.
    pub fn typed(&self, o: Obj) -> Option<(Obj, Element, usize, usize)> {
        let Kind::Typed(t) = self.heap.kind(o) else { return None };
        Some(match self.view(o) {
            Some(v) => (v.buffer, v.e, v.offset, v.len),
            None => (t.buffer, t.element, 0, 0),
        })
    }

    pub fn load(&self, buffer: Obj, at: usize, e: Element, little: bool) -> Option<Value> {
        match self.heap.kind(buffer) {
            Kind::Buffer(b) => Some(read(b.get(at..at.checked_add(e.size())?)?, e, little)),
            Kind::Shared(s) => Some(read(&s.read(at, e.size())?.to_le_bytes(), e, little)),
            _ => None,
        }
    }

    pub fn store(&mut self, buffer: Obj, at: usize, e: Element, v: &Value, little: bool) {
        match self.heap.kind_mut(buffer) {
            Kind::Buffer(b) => {
                if let Some(b) = b.get_mut(at..at.saturating_add(e.size())) {
                    write(b, e, v, little);
                }
            }
            Kind::Shared(s) => {
                let mut b = [0; 8];
                write(&mut b, e, v, little);
                s.write(at, e.size(), u64::from_le_bytes(b));
            }
            _ => {}
        }
    }

    /// Bytes of a buffer, as many as there are.
    pub fn copy_out(&self, buffer: Obj, from: usize, to: usize) -> Vec<u8> {
        match self.heap.kind(buffer) {
            Kind::Buffer(b) => b.get(from.min(b.len())..to.min(b.len())).unwrap_or_default().to_vec(),
            Kind::Shared(s) => (from..to.min(s.len())).filter_map(|i| s.read(i, 1)).map(|b| b as u8).collect(),
            _ => Vec::new(),
        }
    }

    pub fn copy_in(&mut self, buffer: Obj, at: usize, new: &[u8]) {
        match self.heap.kind_mut(buffer) {
            Kind::Buffer(b) if at < b.len() => {
                let n = new.len().min(b.len() - at);
                b[at..at + n].copy_from_slice(&new[..n]);
            }
            Kind::Shared(s) => new.iter().enumerate().for_each(|(i, b)| s.write(at + i, 1, u64::from(*b))),
            _ => {}
        }
    }

    pub fn typed_get(&self, o: Obj, i: usize) -> Option<Value> {
        let v = self.view(o)?;
        if i >= v.len {
            return None;
        }
        self.load(v.buffer, v.offset + i * v.e.size(), v.e, true)
    }

    /// Stores a number or big integer. False if the type does not fit.
    pub fn typed_store(&mut self, o: Obj, i: usize, v: &Value) -> bool {
        let Kind::Typed(t) = self.heap.kind(o) else { return false };
        if t.element.is_big() != matches!(v, Value::BigInt(_)) {
            return false;
        }
        if let Some(w) = self.view(o).filter(|w| i < w.len) {
            self.store(w.buffer, w.offset + i * w.e.size(), w.e, v, true);
        }
        true
    }

    /// Converts any value first. Places outside are ignored.
    pub fn typed_set(&mut self, o: Obj, i: usize, v: &Value) -> Res<()> {
        let v = self.typed_value(o, v)?;
        self.typed_store(o, i, &v);
        Ok(())
    }

    pub fn typed_value(&mut self, o: Obj, v: &Value) -> Res {
        match self.heap.kind(o) {
            Kind::Typed(t) if t.element.is_big() => Ok(Value::BigInt(self.to_bigint(v)?)),
            _ => Ok(Value::Num(self.to_number(v)?)),
        }
    }

    // ---- Atomics ----

    /// Replaces a value by what `f` makes of its bits, in one step.
    pub(crate) fn exchange(&mut self, v: View, i: usize, f: impl FnOnce(u64) -> Option<u64>) -> Value {
        let (at, size) = (v.offset + i * v.e.size(), v.e.size());
        let old = match self.heap.kind_mut(v.buffer) {
            Kind::Buffer(b) => {
                let Some(b) = b.get_mut(at..at + size) else { return Value::Undefined };
                let mut a = [0; 8];
                a[..size].copy_from_slice(b);
                let old = u64::from_le_bytes(a);
                if let Some(new) = f(old) {
                    b.copy_from_slice(&new.to_le_bytes()[..size]);
                }
                old
            }
            Kind::Shared(s) => {
                let _order = s.lock();
                let old = s.read(at, size).unwrap_or_default();
                if let Some(new) = f(old) {
                    s.write(at, size, new);
                }
                old
            }
            _ => 0,
        };
        from_bits(old, v.e)
    }

    pub(crate) fn bits_of(e: Element, v: &Value) -> u64 {
        to_bits(e, v)
    }

    /// Sleeps while the value is `want`. `None` instead of a promise means to
    /// block this thread.
    pub(crate) fn wait(&mut self, v: View, i: usize, want: &Value, ms: f64, promise: Option<Obj>) -> &'static str {
        let Kind::Shared(s) = self.heap.kind(v.buffer) else { return "not-equal" };
        let (s, size) = (s.clone(), v.e.size());
        let Some(state) = s.enqueue(v.offset + i * size, size, to_bits(v.e, want)) else { return "not-equal" };
        let until = (ms < 1e12).then(|| Instant::now() + Duration::from_secs_f64(ms.max(0.0) / 1000.0));
        if let Some(promise) = promise {
            if ms <= 0.0 {
                s.give_up(&state);
                return "timed-out";
            }
            self.waits.push(AsyncWait { promise, memory: s, state, until });
            return "";
        }
        let mut woken = state.woken.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if *woken {
                return "ok";
            }
            // Wakes up now and then, as the whole script may have to end.
            let left = until.map_or(Duration::from_secs(1), |u| u.saturating_duration_since(Instant::now()));
            if until.is_some() && left.is_zero() || self.deadline.is_some_and(|d| Instant::now() > d) {
                break;
            }
            let step = left.min(Duration::from_millis(100));
            woken = state.changed.wait_timeout(woken, step).unwrap_or_else(PoisonError::into_inner).0;
        }
        drop(woken);
        if s.give_up(&state) { "ok" } else { "timed-out" }
    }

    /// Settles the promises of `Atomics.waitAsync` that are ready. True if
    /// some are not.
    pub fn poll_waits(&mut self) -> bool {
        if self.waits.is_empty() {
            return false;
        }
        for w in std::mem::take(&mut self.waits) {
            let woken = *w.state.woken.lock().unwrap_or_else(PoisonError::into_inner);
            let late = w.until.is_some_and(|u| Instant::now() >= u);
            if !woken && !late {
                self.waits.push(w);
                continue;
            }
            let ok = woken || w.memory.give_up(&w.state);
            self.resolve_promise(w.promise, Value::str(if ok { "ok" } else { "timed-out" }));
        }
        !self.waits.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves() {
        for h in 0..=u16::MAX {
            let n = half_to_f64(h);
            if !n.is_nan() {
                assert_eq!(f64_to_half(n), h, "{h:x}");
            }
        }
        for (n, want) in [(65519.99, 0x7BFF), (65520.0, 0x7C00), (2f64.powi(-25), 0), (3.0 * 2f64.powi(-26), 1)] {
            assert_eq!(f64_to_half(n), want, "{n}");
        }
        // A detour through 32 bits would round twice.
        assert_eq!(f64_to_half(1.000_488_281_25 + 2f64.powi(-30)), 0x3C01);
    }

    #[test]
    fn memory_of_several_threads() {
        let s = Shared::new(16, None);
        let work = |_| {
            let s = s.clone();
            std::thread::spawn(move || {
                for _ in 0..1000 {
                    let _order = s.lock();
                    s.write(4, 4, s.read(4, 4).expect("inside") + 1);
                }
            })
        };
        let all: Vec<_> = (0..4).map(work).collect();
        all.into_iter().for_each(|t| t.join().expect("thread"));
        assert_eq!(s.read(4, 4), Some(4000));
        assert_eq!((s.read(3, 4), s.read(14, 4), s.read(usize::MAX, 2)), (Some(4000 << 8 & 0xFFFF_FFFF), None, None));
        assert!(!s.grow(20));
    }
}
