//! Values as bytes: for sending them to another thread, for keeping them in a
//! file, and for copies. Nothing in the bytes is trusted when reading them.

use crate::bigint::BigInt;
use crate::builtins::typed::proto_of;
use crate::heap::{Flags, HashMap};
use crate::object::{Element, Kind, Res, Table};
use crate::realm::Proto;
use crate::value::{Flat, Obj, Str, Value};
use crate::vm::Vm;
use std::rc::Rc;

/// Deeper structures are refused instead of using up the stack.
const MAX_DEPTH: u32 = 1500;

mod tag {
    pub const UNDEFINED: u8 = 0;
    pub const NULL: u8 = 1;
    pub const FALSE: u8 = 2;
    pub const TRUE: u8 = 3;
    pub const INT: u8 = 4;
    pub const NUM: u8 = 5;
    pub const LATIN: u8 = 6;
    pub const WIDE: u8 = 7;
    pub const BIGINT: u8 = 8;
    /// An object that came before.
    pub const SEEN: u8 = 9;
    pub const OBJECT: u8 = 10;
    pub const ARRAY: u8 = 11;
    pub const HOLE: u8 = 12;
    pub const DATE: u8 = 13;
    pub const REGEXP: u8 = 14;
    pub const MAP: u8 = 15;
    pub const SET: u8 = 16;
    pub const BUFFER: u8 = 17;
    pub const TYPED: u8 = 18;
    pub const VIEW: u8 = 19;
    pub const PRIMITIVE: u8 = 20;
    pub const ERROR: u8 = 21;
    pub const SPECIAL: u8 = 22;
}

const ELEMENTS: [Element; 12] = [
    Element::I8,
    Element::U8,
    Element::U8Clamped,
    Element::I16,
    Element::U16,
    Element::I32,
    Element::U32,
    Element::F32,
    Element::F64,
    Element::I64,
    Element::U64,
    Element::F16,
];

const ERRORS: [(&str, Proto); 7] = [
    ("Error", Proto::Error),
    ("EvalError", Proto::EvalError),
    ("RangeError", Proto::RangeError),
    ("ReferenceError", Proto::ReferenceError),
    ("SyntaxError", Proto::SyntaxError),
    ("TypeError", Proto::TypeError),
    ("URIError", Proto::UriError),
];

struct Writer<'a> {
    out: Vec<u8>,
    seen: HashMap<Obj, u32>,
    /// Asked about objects that are not from the language itself. Returns
    /// nothing, or a name and some value that describes the object.
    special: &'a Value,
    depth: u32,
}

impl Writer<'_> {
    fn count(&mut self, n: usize) {
        let mut n = n;
        while n > 127 {
            self.out.push(n as u8 | 128);
            n >>= 7;
        }
        self.out.push(n as u8);
    }

    fn text(&mut self, s: &Str) {
        match s.flat() {
            Flat::Latin(b) => {
                self.out.push(tag::LATIN);
                self.count(b.len());
                self.out.extend_from_slice(b);
            }
            Flat::Wide(w) => {
                self.out.push(tag::WIDE);
                self.count(w.len());
                self.out.extend(w.iter().flat_map(|u| u.to_le_bytes()));
            }
        }
    }

    fn value(&mut self, vm: &mut Vm, v: &Value) -> Res<()> {
        match v {
            Value::Undefined => self.out.push(tag::UNDEFINED),
            Value::Null => self.out.push(tag::NULL),
            Value::Bool(b) => self.out.push(if *b { tag::TRUE } else { tag::FALSE }),
            Value::Num(n) if f64::from(*n as i32).to_bits() == n.to_bits() => {
                self.out.push(tag::INT);
                let n = *n as i32;
                self.count(((n << 1) ^ (n >> 31)) as u32 as usize);
            }
            Value::Num(n) => {
                self.out.push(tag::NUM);
                self.out.extend(n.to_le_bytes());
            }
            Value::Str(s) => self.text(s),
            Value::BigInt(b) => {
                self.out.push(tag::BIGINT);
                self.text(&Str::new(&b.to_string_radix(16)));
            }
            Value::Obj(o) => {
                if self.depth >= MAX_DEPTH {
                    return Err(vm.range_error("Maximum call stack size exceeded"));
                }
                self.depth += 1;
                let r = self.object(vm, *o, v);
                self.depth -= 1;
                r?;
            }
            _ => {
                // The other side complains in its own words.
                vm.call(&self.special.clone(), Value::Undefined, std::slice::from_ref(v))?;
                self.out.push(tag::UNDEFINED);
            }
        }
        Ok(())
    }

    fn properties(&mut self, vm: &mut Vm, o: Obj) -> Res<()> {
        let all = vm.enumerable_names(o)?;
        self.count(all.len());
        for k in all {
            let name = vm.heap.atoms.text(k);
            self.text(&name);
            let v = vm.get(o, k)?;
            let v = vm.keep(v);
            self.value(vm, &v)?;
        }
        Ok(())
    }

    fn object(&mut self, vm: &mut Vm, o: Obj, v: &Value) -> Res<()> {
        if let Some(n) = self.seen.get(&o) {
            self.out.push(tag::SEEN);
            let n = *n as usize;
            self.count(n);
            return Ok(());
        }
        let ordinary = |vm: &Vm| {
            let p = vm.heap.proto(o);
            p.is_none() || p == Some(vm.proto(Proto::Object))
        };
        let own = match vm.heap.kind(o) {
            Kind::Ordinary => ordinary(vm),
            Kind::Array(_) | Kind::Arguments(_) | Kind::Primitive(_) | Kind::Date(_) | Kind::RegExp(_) => true,
            Kind::Map(_) | Kind::Set(_) | Kind::Buffer(_) | Kind::Typed(_) | Kind::DataView(_) => true,
            _ => false,
        };
        if !own && self.special.as_obj().is_some() {
            let r = vm.call(&self.special.clone(), Value::Undefined, std::slice::from_ref(v))?;
            let r = vm.keep(r);
            if let [name, data] = &vm.array_items(&r)[..] {
                self.seen.insert(o, self.seen.len() as u32);
                self.out.push(tag::SPECIAL);
                self.value(vm, name)?;
                return self.value(vm, data);
            }
        }
        self.seen.insert(o, self.seen.len() as u32);
        match vm.heap.kind(o) {
            Kind::Array(items) => {
                let items = items.clone();
                self.out.push(tag::ARRAY);
                self.count(items.len());
                for i in &items {
                    if matches!(i, Value::Empty) { self.out.push(tag::HOLE) } else { self.value(vm, i)? }
                }
            }
            Kind::Date(t) => {
                let t = *t;
                self.out.push(tag::DATE);
                self.out.extend(t.to_le_bytes());
            }
            Kind::RegExp(r) => {
                let (source, flags) = (r.source.clone(), r.flags.clone());
                self.out.push(tag::REGEXP);
                self.text(&source);
                self.text(&flags);
            }
            Kind::Map(t) => {
                let all: Vec<_> = t.entries.iter().flatten().cloned().collect();
                self.out.push(tag::MAP);
                self.count(all.len());
                for (k, v) in &all {
                    self.value(vm, k)?;
                    self.value(vm, v)?;
                }
            }
            Kind::Set(t) => {
                let all: Vec<_> = t.entries.iter().flatten().cloned().collect();
                self.out.push(tag::SET);
                self.count(all.len());
                for (k, _) in &all {
                    self.value(vm, k)?;
                }
            }
            Kind::Buffer(b) => {
                self.out.push(tag::BUFFER);
                self.count(b.len());
                self.out.extend_from_slice(b);
            }
            Kind::Typed(t) => {
                let (buffer, e, offset) = (t.buffer, t.element, t.offset);
                let Some(length) = vm.view(o).map(|v| v.len) else {
                    return Err(vm.type_error("the buffer of this object is gone"));
                };
                self.out.push(tag::TYPED);
                self.out.push(ELEMENTS.iter().position(|x| *x == e).unwrap_or(0) as u8);
                self.count(offset);
                self.count(length);
                self.value(vm, &Value::Obj(buffer))?;
            }
            Kind::DataView(t) => {
                let (buffer, offset) = (t.buffer, t.offset);
                let Some(length) = vm.view(o).map(|v| v.len) else {
                    return Err(vm.type_error("the buffer of this object is gone"));
                };
                self.out.push(tag::VIEW);
                self.count(offset);
                self.count(length);
                self.value(vm, &Value::Obj(buffer))?;
            }
            Kind::Primitive(v) => {
                let v = v.clone();
                self.out.push(tag::PRIMITIVE);
                self.value(vm, &v)?;
            }
            Kind::Error => {
                let get = |vm: &mut Vm, name: &str| {
                    let k = vm.heap.key(name);
                    vm.get(o, k)
                };
                let name = get(vm, "name")?;
                let name = vm.to_str(&name)?.to_text();
                self.out.push(tag::ERROR);
                self.out.push(ERRORS.iter().position(|(n, _)| *n == name).unwrap_or(0) as u8);
                for part in ["message", "stack"] {
                    let v = get(vm, part)?;
                    let v = if v.is_undefined() { v } else { Value::Str(vm.to_str(&v)?) };
                    self.value(vm, &v)?;
                }
                let cause = vm.heap.key("cause");
                let cause = if vm.get_own(o, cause)?.is_some() { vm.get(o, cause)? } else { Value::Undefined };
                let cause = vm.keep(cause);
                self.value(vm, &cause)?;
            }
            _ => {
                self.out.push(tag::OBJECT);
                self.properties(vm, o)?;
            }
        }
        Ok(())
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    seen: Vec<Value>,
    special: &'a Value,
    depth: u32,
}

/// The bytes make no sense.
struct Broken;

enum Failed {
    Broken,
    Thrown(Value),
}

impl From<Broken> for Failed {
    fn from(_: Broken) -> Failed {
        Failed::Broken
    }
}

impl From<Value> for Failed {
    fn from(v: Value) -> Failed {
        Failed::Thrown(v)
    }
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], Broken> {
        let (a, b) = self.bytes.split_at_checked(n).ok_or(Broken)?;
        self.bytes = b;
        Ok(a)
    }

    fn byte(&mut self) -> Result<u8, Broken> {
        Ok(self.take(1)?[0])
    }

    fn count(&mut self) -> Result<usize, Broken> {
        let mut n = 0usize;
        for shift in (0..63).step_by(7) {
            let b = self.byte()?;
            n |= usize::from(b & 127) << shift;
            if b < 128 {
                return Ok(n);
            }
        }
        Err(Broken)
    }

    fn num(&mut self) -> Result<f64, Broken> {
        Ok(f64::from_le_bytes(*self.take(8)?.first_chunk().ok_or(Broken)?))
    }

    fn text(&mut self) -> Result<Str, Broken> {
        match self.byte()? {
            tag::LATIN => {
                let n = self.count()?;
                Ok(Str::latin(self.take(n)?))
            }
            tag::WIDE => {
                let n = self.count()?.checked_mul(2).ok_or(Broken)?;
                let units: Vec<u16> = self.take(n)?.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
                Ok(Str::from_units(&units))
            }
            _ => Err(Broken),
        }
    }

    fn value(&mut self, vm: &mut Vm) -> Result<Value, Failed> {
        if self.depth > MAX_DEPTH + 8 {
            return Err(Failed::Broken);
        }
        self.depth += 1;
        let v = self.any(vm);
        self.depth -= 1;
        v
    }

    /// Everything takes at least a byte, so this is no way to ask for a lot.
    fn list_length(&mut self) -> Result<usize, Broken> {
        let n = self.count()?;
        if n > self.bytes.len() { Err(Broken) } else { Ok(n) }
    }

    fn any(&mut self, vm: &mut Vm) -> Result<Value, Failed> {
        let kind = *self.bytes.first().ok_or(Broken)?;
        if matches!(kind, tag::LATIN | tag::WIDE) {
            return Ok(Value::Str(self.text()?));
        }
        self.byte()?;
        let o = match kind {
            tag::UNDEFINED => return Ok(Value::Undefined),
            tag::NULL => return Ok(Value::Null),
            tag::FALSE => return Ok(Value::Bool(false)),
            tag::TRUE => return Ok(Value::Bool(true)),
            tag::INT => {
                let n = self.count()? as u32;
                return Ok(Value::Num(f64::from((n >> 1) as i32 ^ -((n & 1) as i32))));
            }
            tag::NUM => {
                let n = self.num()?;
                // Other bits of "not a number" mean something else in here.
                return Ok(Value::Num(if n.is_nan() { f64::NAN } else { n }));
            }
            tag::BIGINT => {
                let t = self.text()?.to_text();
                let (minus, digits) = t.strip_prefix('-').map_or((false, &*t), |d| (true, d));
                let b = BigInt::parse_radix(digits, 16).ok_or(Broken)?;
                return Ok(Value::BigInt(Rc::new(if minus { b.neg() } else { b })));
            }
            tag::SEEN => {
                let n = self.count()?;
                return Ok(self.seen.get(n).cloned().ok_or(Broken)?);
            }
            tag::OBJECT => {
                let o = vm.plain_object();
                self.seen.push(Value::Obj(o));
                for _ in 0..self.list_length()? {
                    let name = self.text()?;
                    let v = self.value(vm)?;
                    let k = vm.heap.atoms.key(&name);
                    vm.heap.put(o, k, v, Flags::ALL);
                }
                return Ok(Value::Obj(o));
            }
            tag::ARRAY => {
                let n = self.list_length()?;
                let o = vm.new_array(Vec::with_capacity(n));
                self.seen.push(Value::Obj(o));
                for _ in 0..n {
                    let v = if self.bytes.first() == Some(&tag::HOLE) {
                        self.byte()?;
                        Value::Empty
                    } else {
                        self.value(vm)?
                    };
                    if let Kind::Array(items) = vm.heap.kind_mut(o) {
                        items.push(v);
                    }
                }
                return Ok(Value::Obj(o));
            }
            tag::DATE => {
                let t = self.num()?;
                vm.new_object(Proto::Date, Kind::Date(if t.is_nan() { f64::NAN } else { t }))
            }
            tag::REGEXP => {
                let (source, flags) = (self.text()?, self.text()?);
                vm.new_regexp(&source, &flags)?
            }
            tag::MAP | tag::SET => {
                let n = self.list_length()?;
                let is_map = kind == tag::MAP;
                let table = Box::new(Table::default());
                let o = if is_map {
                    vm.new_object(Proto::Map, Kind::Map(table))
                } else {
                    vm.new_object(Proto::Set, Kind::Set(table))
                };
                self.seen.push(Value::Obj(o));
                for _ in 0..n {
                    let k = self.value(vm)?;
                    let v = if is_map { self.value(vm)? } else { k.clone() };
                    if let Kind::Map(t) | Kind::Set(t) = vm.heap.kind_mut(o) {
                        t.set(k, v);
                    }
                }
                return Ok(Value::Obj(o));
            }
            tag::BUFFER => {
                let n = self.count()?;
                let b = self.take(n)?.to_vec();
                vm.new_object(Proto::ArrayBuffer, Kind::Buffer(b.into()))
            }
            tag::TYPED | tag::VIEW => {
                let element = match kind {
                    tag::TYPED => *ELEMENTS.get(usize::from(self.byte()?)).ok_or(Broken)?,
                    _ => Element::U8,
                };
                let (offset, length) = (self.count()?, self.count()?);
                // The buffer comes after the view that needs it.
                let place = self.seen.len();
                self.seen.push(Value::Undefined);
                let buffer = self.value(vm)?.as_obj().ok_or(Broken)?;
                let Kind::Buffer(b) = vm.heap.kind(buffer) else { return Err(Failed::Broken) };
                let end = length.checked_mul(element.size()).and_then(|n| n.checked_add(offset));
                if end.is_none_or(|e| e > b.len()) || offset % element.size() != 0 {
                    return Err(Failed::Broken);
                }
                let t = vm.new_view(buffer, element, offset, Some(length));
                let o = match kind {
                    tag::TYPED => vm.new_object(proto_of(element), Kind::Typed(t)),
                    _ => vm.new_object(Proto::DataView, Kind::DataView(t)),
                };
                self.seen[place] = Value::Obj(o);
                return Ok(Value::Obj(o));
            }
            tag::PRIMITIVE => {
                let place = self.seen.len();
                self.seen.push(Value::Undefined);
                let v = self.value(vm)?;
                if matches!(v, Value::Obj(_) | Value::Undefined | Value::Null) {
                    return Err(Failed::Broken);
                }
                let o = vm.to_object(&v)?;
                self.seen[place] = Value::Obj(o);
                return Ok(Value::Obj(o));
            }
            tag::ERROR => {
                let (_, proto) = *ERRORS.get(usize::from(self.byte()?)).ok_or(Broken)?;
                let o = vm.new_object(proto, Kind::Error);
                self.seen.push(Value::Obj(o));
                for part in ["message", "stack", "cause"] {
                    let v = self.value(vm)?;
                    if !v.is_undefined() {
                        let k = vm.heap.key(part);
                        vm.heap.put(o, k, v, Flags::HIDDEN);
                    }
                }
                return Ok(Value::Obj(o));
            }
            tag::SPECIAL => {
                let place = self.seen.len();
                self.seen.push(Value::Undefined);
                let args = [self.value(vm)?, self.value(vm)?];
                let v = vm.call(self.special, Value::Undefined, &args)?;
                let v = vm.keep(v);
                self.seen[place] = v.clone();
                return Ok(v);
            }
            _ => return Err(Failed::Broken),
        };
        self.seen.push(Value::Obj(o));
        Ok(Value::Obj(o))
    }
}

/// `special` is a function that is asked about functions, symbols and objects
/// of classes. It throws, returns nothing, or a list of a name and a value.
pub fn write(vm: &mut Vm, v: &Value, special: &Value) -> Res<Vec<u8>> {
    let mut w = Writer { out: Vec::new(), seen: HashMap::default(), special, depth: 0 };
    vm.scoped(&[v.clone(), special.clone()], |vm| w.value(vm, v))?;
    Ok(w.out)
}

/// The opposite. `special` gets a name and a value. `None` if the bytes are
/// broken.
pub fn read(vm: &mut Vm, bytes: &[u8], special: &Value) -> Res<Option<Value>> {
    let mut r = Reader { bytes, seen: Vec::new(), special, depth: 0 };
    let v = vm.scoped(std::slice::from_ref(special), |vm| r.value(vm));
    match v {
        Ok(v) => Ok(Some(vm.keep(v))),
        Err(Failed::Broken) => Ok(None),
        Err(Failed::Thrown(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "(() => { const a = { n: -5, big: 1e300, s: 'é', w: 'ő', u: undefined, z: null, yes: true, d: new Date(5),
        r: /x+/gi, m: new Map([[1, { k: 2 }]]), set: new Set(['q']), list: [1, , 3], i: -(2n ** 70n), e: new TypeError('no'),
        o: Object(7), 0: 'index' };
        a.self = a; a.f = new Float32Array([1.5, 2, 3]).subarray(1); a.b = a.f.buffer; return a })()";
    const LOOK: &str = "(o => [o.n, o.big, o.s, o.w, 'u' in o, o.z, o.yes, +o.d, String(o.r), o.m.get(1).k, o.set.has('q'), 1 in o.list,
        o.list.length, String(o.i), o.e instanceof TypeError, o.e.message, typeof o.o, o.self === o, o.f.length, o.f[0],
        o.b === o.f.buffer, o[0], Object.keys(o).length].join())";

    fn eval(vm: &mut Vm, text: &str) -> Value {
        let source = crate::code::Source::new("test", text);
        let ast = crate::parser::parse(&source.text(), false).unwrap_or_else(|e| panic!("{}", e.message));
        let code = crate::compiler::compile(&ast, source).unwrap_or_else(|e| panic!("{}", e.message));
        let r = vm.enter(|vm| vm.run_code(&code));
        let v = r.unwrap_or_else(|e| panic!("{}", vm.display(&e)));
        vm.hold(v.clone());
        v
    }

    #[test]
    fn copies_look_the_same() {
        let mut vm = Vm::new();
        let v = eval(&mut vm, SOURCE);
        let look = eval(&mut vm, LOOK);
        let bytes = write(&mut vm, &v, &Value::Undefined).expect("written");
        let copy = read(&mut vm, &bytes, &Value::Undefined).expect("read").expect("whole");
        let text = |vm: &mut Vm, v: Value| {
            let r = vm.call(&look, Value::Undefined, &[v]).expect("text");
            vm.display(&r)
        };
        assert_eq!(text(&mut vm, copy), text(&mut vm, v));
    }

    #[test]
    fn broken_bytes_do_no_harm() {
        let mut vm = Vm::new();
        let v = eval(&mut vm, SOURCE);
        let bytes = write(&mut vm, &v, &Value::Undefined).expect("written");
        let mut seed = 1u32;
        for i in 0..bytes.len() {
            let _ = read(&mut vm, &bytes[..i], &Value::Undefined);
            for _ in 0..8 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let mut b = bytes.clone();
                b[i] = (seed >> 16) as u8;
                let _ = read(&mut vm, &b, &Value::Undefined);
            }
        }
        let deep = [tag::ARRAY, 1].repeat(100_000);
        assert!(matches!(read(&mut vm, &deep, &Value::Undefined), Ok(None)));
    }
}
