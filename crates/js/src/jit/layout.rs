//! Where values and objects keep what. Rust does not promise any layout, so
//! it is looked up when the program runs. If something is not as expected,
//! there is no machine code, only the interpreter.

use crate::heap::{Heap, Object};
use crate::object::{Closure, Element, Kind, Typed};
use crate::value::{CellId, Obj, Str, TextLayout, Value};
use crate::vm::{Frame, Vm};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub undefined: u32,
    pub null: u32,
    pub boolean: u32,
    pub num: u32,
    pub text: u32,
    pub big: u32,
    pub obj: u32,
    pub empty: u32,
    pub cell: u32,
    /// Inside of a `Vec`.
    pub vec_ptr: i32,
    pub vec_len: i32,
    pub vec_cap: i32,
    /// First byte of a `Kind`.
    pub array: u8,
    /// Where a list or box inside of a `Kind` starts.
    pub list: i32,
    pub object_size: i64,
    pub shape: i32,
    pub slots: i32,
    pub kind: i32,
    pub frozen: i32,
    pub extensible: i32,
    pub age: i32,
    /// From the value of a cell to its age.
    pub cell_age: i32,
    pub cell_size: i64,
    pub cell_value: i32,
    // From here inside of a `Vm`.
    pub objects: i32,
    pub cells: i32,
    pub epoch: i32,
    pub stack: i32,
    pub pc: i32,
    pub budget: i32,
    pub result: i32,
    pub floor: i32,
    pub base: i32,
    pub frames: i32,
    pub frame_limit: i32,
    pub stack_limit: i32,
    // A function: its code, and the variables it took along.
    pub function: u8,
    pub boxed: i32,
    pub code: i32,
    pub captures: i32,
    /// From a counted list to its first element.
    pub counted: i32,
    pub frame_size: i64,
    pub frame_code: i32,
    pub frame_pc: i32,
    pub frame_base: i32,
    pub frame_function: i32,
    pub frame_target: i32,
    // Typed arrays.
    pub typed: u8,
    pub buffer: u8,
    pub typed_buffer: i32,
    pub typed_element: i32,
    pub typed_offset: i32,
    pub typed_length: i32,
    /// Without it, texts are left to helpers.
    pub flat: Option<TextLayout>,
}

/// The bytes of a value. Those that mean nothing may hold anything.
pub fn words<T, const N: usize>(v: &T) -> [u64; N] {
    let mut out = [0u64; N];
    assert_eq!(size_of::<T>(), N * 8);
    // The compiler must not know where the bytes come from, as it would make
    // up something for those that were never written.
    let from = std::hint::black_box(std::ptr::from_ref(v).cast::<u64>());
    // SAFETY: as many bytes as both have, copied as they are.
    unsafe { std::ptr::copy_nonoverlapping(from, std::hint::black_box(out.as_mut_ptr()), N) };
    std::hint::black_box(out)
}

fn value(v: &Value) -> (u32, u32, u64) {
    let [a, b] = words::<Value, 2>(v);
    (a as u32, (a >> 32) as u32, b)
}

fn find() -> Option<Layout> {
    let tag = |v: &Value| value(v).0;
    // Payloads: 32 bits after the tag, or the second word.
    let checks = [
        value(&Value::Num(1.5)).2 == 1.5f64.to_bits(),
        value(&Value::Num(-7.25)).2 == (-7.25f64).to_bits(),
        value(&Value::Obj(Obj(0x1234_5678))).1 == 0x1234_5678,
        value(&Value::Cell(CellId(0x8765_4321))).1 == 0x8765_4321,
        value(&Value::Bool(true)).1 & 0xFF == 1,
        value(&Value::Bool(false)).1 & 0xFF == 0,
        tag(&Value::Num(0.0)) == tag(&Value::Num(9.0)),
        tag(&Value::Bool(true)) == tag(&Value::Bool(false)),
    ];
    let tags = [
        Value::Undefined,
        Value::Null,
        Value::Bool(true),
        Value::Num(1.0),
        Value::Str(Str::default()),
        Value::BigInt(Default::default()),
        Value::Obj(Obj(1)),
        Value::Empty,
        Value::Cell(CellId(1)),
    ];
    let tags: Vec<u32> = tags.iter().map(tag).collect();
    let distinct = tags.iter().enumerate().all(|(i, t)| !tags[..i].contains(t));
    if !checks.iter().all(|c| *c) || !distinct {
        return None;
    }

    let mut list: Vec<Value> = Vec::with_capacity(11);
    list.resize(3, Value::Null);
    let at = list.as_ptr() as u64;
    let place = |w: &[u64], v: u64| w.iter().position(|x| *x == v).map(|i| i as i32 * 8);
    let w = words::<Vec<Value>, 3>(&list);
    let (vec_ptr, vec_len, vec_cap) = (place(&w, at)?, place(&w, 3)?, place(&w, 11)?);
    let array = Kind::Array(list);
    let w = words::<Kind, 4>(&array);
    let start = place(&w, at)? - vec_ptr;
    let first = |k: &Kind| words::<Kind, 4>(k)[0] as u8;
    let (function, boxed) = Closure::in_kind()?;
    // A counted list is known by two words: its place and its length.
    let counted_list: std::rc::Rc<[CellId]> = std::rc::Rc::new([CellId(7), CellId(8), CellId(9)]);
    let w = words::<std::rc::Rc<[CellId]>, 2>(&counted_list);
    let which = w.iter().position(|w| *w != 3)?;
    let counted = (counted_list.as_ptr() as u64).checked_sub(w[which])? as i32;
    let captures = (std::mem::offset_of!(Closure, captures) + which * 8) as i32;
    if size_of::<Frame>() != 64 || !Frame::is_plain_when_zero() || !(0..=64).contains(&counted) {
        return None;
    }
    if words::<Option<Obj>, 1>(&Some(Obj(0x1234_5678))) != [1 | 0x1234_5678 << 32] {
        return None;
    }
    let bytes: Vec<u8> = vec![1; 5];
    let at = bytes.as_ptr() as u64;
    let buffer = Kind::Buffer(bytes);
    let w = words::<Kind, 4>(&buffer);
    let same_place = w[(start + vec_ptr) as usize / 8] == at && w[(start + vec_len) as usize / 8] == 5;
    let view = Box::new(Typed { buffer: Obj(0), element: Element::U8, offset: 0, length: 0 });
    let at = std::ptr::from_ref(&*view) as u64;
    let view = Kind::Typed(view);
    let typed = first(&view);
    if !same_place || place(&words::<Kind, 4>(&view), at) != Some(boxed) || size_of::<Element>() != 1 {
        return None;
    }
    let heap = |o: usize| (std::mem::offset_of!(Vm, heap) + o) as i32;
    let (cell_size, cell_value) = Heap::cell_layout()?;
    if size_of::<Option<Object>>() != size_of::<Object>() {
        return None;
    }
    Some(Layout {
        undefined: tags[0],
        null: tags[1],
        boolean: tags[2],
        num: tags[3],
        text: tags[4],
        big: tags[5],
        obj: tags[6],
        empty: tags[7],
        cell: tags[8],
        vec_ptr,
        vec_len,
        vec_cap,
        array: first(&array),
        list: start,
        object_size: size_of::<Object>() as i64,
        shape: std::mem::offset_of!(Object, shape) as i32,
        slots: std::mem::offset_of!(Object, slots) as i32,
        kind: std::mem::offset_of!(Object, kind) as i32,
        frozen: std::mem::offset_of!(Object, frozen) as i32,
        extensible: Heap::EXTENSIBLE as i32,
        age: Heap::age_places().0,
        cell_age: Heap::age_places().1 - cell_value,
        cell_size,
        cell_value,
        objects: heap(Heap::OBJECTS),
        cells: heap(Heap::CELLS),
        epoch: heap(std::mem::offset_of!(Heap, epoch)),
        stack: std::mem::offset_of!(Vm, stack) as i32,
        pc: Vm::PC as i32,
        budget: Vm::BUDGET as i32,
        result: Vm::RESULT as i32,
        floor: Vm::FLOOR as i32,
        base: Vm::BASE as i32,
        frames: std::mem::offset_of!(Vm, frames) as i32,
        frame_limit: Vm::FRAME_LIMIT as i32,
        stack_limit: Vm::STACK_LIMIT as i32,
        function,
        boxed,
        code: std::mem::offset_of!(Closure, code) as i32,
        captures,
        counted,
        frame_size: size_of::<Frame>() as i64,
        frame_code: std::mem::offset_of!(Frame, code) as i32,
        frame_pc: std::mem::offset_of!(Frame, pc) as i32,
        frame_base: std::mem::offset_of!(Frame, base) as i32,
        frame_function: std::mem::offset_of!(Frame, function) as i32,
        frame_target: std::mem::offset_of!(Frame, new_target) as i32,
        typed,
        buffer: first(&buffer),
        typed_buffer: std::mem::offset_of!(Typed, buffer) as i32,
        typed_element: std::mem::offset_of!(Typed, element) as i32,
        typed_offset: std::mem::offset_of!(Typed, offset) as i32,
        typed_length: std::mem::offset_of!(Typed, length) as i32,
        flat: Str::layout(),
    })
}

pub fn layout() -> Option<&'static Layout> {
    static LAYOUT: OnceLock<Option<Layout>> = OnceLock::new();
    LAYOUT.get_or_init(find).as_ref()
}

#[cfg(test)]
mod tests {
    #[test]
    fn is_found() {
        // Without it everything works, but slowly.
        let l = super::layout().expect("found");
        assert!(l.flat.is_some());
    }
}
