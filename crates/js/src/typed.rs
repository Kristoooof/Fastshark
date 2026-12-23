//! `ArrayBuffer` and the typed views of it.

use crate::bigint::BigInt;
use crate::object::*;
use crate::value::{Obj, Value};
use crate::vm::Vm;
use std::rc::Rc;

pub fn read(b: &[u8], e: Element, little: bool) -> Value {
    fn bytes<const N: usize>(b: &[u8], little: bool) -> [u8; N] {
        let mut a = [0; N];
        a.copy_from_slice(&b[..N]);
        if !little {
            a.reverse();
        }
        a
    }
    Value::Num(match e {
        Element::I8 => f64::from(b[0] as i8),
        Element::U8 | Element::U8Clamped => f64::from(b[0]),
        Element::I16 => f64::from(i16::from_le_bytes(bytes(b, little))),
        Element::U16 => f64::from(u16::from_le_bytes(bytes(b, little))),
        Element::I32 => f64::from(i32::from_le_bytes(bytes(b, little))),
        Element::U32 => f64::from(u32::from_le_bytes(bytes(b, little))),
        Element::F32 => f64::from(f32::from_le_bytes(bytes(b, little))),
        Element::F64 => f64::from_le_bytes(bytes(b, little)),
        Element::I64 => return Value::BigInt(Rc::new(BigInt::from_i64(i64::from_le_bytes(bytes(b, little))))),
        Element::U64 => return Value::BigInt(Rc::new(BigInt::from_u64(u64::from_le_bytes(bytes(b, little))))),
    })
}

/// The value must already be a number, or a big integer for 64 bit types.
pub fn write(b: &mut [u8], e: Element, v: &Value, little: bool) {
    let n = if let Value::Num(n) = v { *n } else { 0.0 };
    let int = crate::convert::to_int32(n);
    let mut out = [0u8; 8];
    match e {
        Element::I8 | Element::U8 => out[0] = int as u8,
        // Rounds halves to even, and keeps to the range.
        Element::U8Clamped => out[0] = n.clamp(0.0, 255.0).round_ties_even() as u8,
        Element::I16 | Element::U16 => out[..2].copy_from_slice(&(int as u16).to_le_bytes()),
        Element::I32 | Element::U32 => out[..4].copy_from_slice(&int.to_le_bytes()),
        Element::F32 => out[..4].copy_from_slice(&(n as f32).to_le_bytes()),
        Element::F64 => out = n.to_le_bytes(),
        Element::I64 | Element::U64 => {
            let v = if let Value::BigInt(b) = v { b.low_u64() } else { 0 };
            out = v.to_le_bytes();
        }
    }
    let size = e.size();
    if !little {
        out[..size].reverse();
    }
    b[..size].copy_from_slice(&out[..size]);
}

impl Vm {
    pub fn typed(&self, o: Obj) -> Option<(Obj, Element, usize, usize)> {
        if let Kind::Typed(t) = self.heap.kind(o) { Some((t.buffer, t.element, t.offset, t.length)) } else { None }
    }

    pub fn typed_get(&self, o: Obj, i: usize) -> Option<Value> {
        let (buffer, e, offset, length) = self.typed(o)?;
        if i >= length {
            return None;
        }
        let Kind::Buffer(b) = self.heap.kind(buffer) else { return None };
        let at = offset + i * e.size();
        Some(read(b.get(at..at + e.size())?, e, true))
    }

    /// Stores a number or big integer. False if the type does not fit.
    pub fn typed_store(&mut self, o: Obj, i: usize, v: &Value) -> bool {
        let Some((buffer, e, offset, length)) = self.typed(o) else { return false };
        if matches!(e, Element::I64 | Element::U64) != matches!(v, Value::BigInt(_)) {
            return false;
        }
        if i < length
            && let Kind::Buffer(b) = self.heap.kind_mut(buffer)
        {
            let at = offset + i * e.size();
            if let Some(b) = b.get_mut(at..at + e.size()) {
                write(b, e, v, true);
            }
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
        match self.typed(o) {
            Some((_, Element::I64 | Element::U64, ..)) => Ok(Value::BigInt(self.to_bigint(v)?)),
            _ => Ok(Value::Num(self.to_number(v)?)),
        }
    }
}
