//! `WebAssembly`: what scripts see of modules.

use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Obj, Value};
use crate::vm::{Call, Vm};
use crate::wasm::read::{Item, Out};
use crate::wasm::run::{Global, Memory, Table, Tag, Thing};
use crate::wasm::types::{GlobalType, Limits, ValType};
use crate::wasm::{Module, Wrong};
use std::rc::Rc;
use std::sync::Arc;

/// The object is only made when a script asks for it.
pub fn install(vm: &mut Vm) {
    if !crate::wasm::works() {
        return;
    }
    let key = vm.heap.key("WebAssembly");
    let get = vm.native("get WebAssembly", 0, |vm, _| {
        let o = make(vm);
        vm.set_global_value("WebAssembly", Value::Obj(o));
        Ok(Value::Obj(o))
    });
    let set = vm.native("set WebAssembly", 1, |vm, c| {
        let v = vm.arg(c, 0);
        vm.set_global_value("WebAssembly", v);
        Ok(Value::Undefined)
    });
    let global = vm.global;
    vm.heap.put(global, key, Value::accessor(Some(get), Some(set)), Flags::HIDDEN);
}

fn make(vm: &mut Vm) -> Obj {
    let o = vm.plain_object();
    vm.tag(o, "WebAssembly");
    visible(vm, o, &[("compile", 1, compile), ("validate", 1, validate), ("instantiate", 1, instantiate)]);
    let class = |vm: &mut Vm, name: &str, length: u32, f: Native, p: Proto| {
        let proto = vm.proto(p);
        let c = vm.constructor_for(name, length, f, proto);
        let key = vm.heap.key(name);
        vm.heap.put(o, key, Value::Obj(c), Flags::HIDDEN);
        vm.tag(proto, &format!("WebAssembly.{name}"));
        (c, proto)
    };
    let (c, _) = class(vm, "Module", 1, new_module, Proto::WasmModule);
    visible(vm, c, &[("customSections", 2, customs), ("exports", 1, exports), ("imports", 1, imports)]);
    let (_, p) = class(vm, "Instance", 1, new_instance, Proto::WasmInstance);
    vm.getter(p, "exports", |vm, c| {
        let o = this(vm, c, "Instance", |t| matches!(t, Thing::Instance(_)))?;
        Ok(vm.heap.find(o, k::SPARSE).map(|s| s.value).unwrap_or_default())
    });
    let (_, p) = class(vm, "Memory", 1, new_memory, Proto::WasmMemory);
    visible(vm, p, &[("grow", 1, memory_grow)]);
    vm.getter(p, "buffer", |vm, c| {
        let (_, m) = this_memory(vm, c)?;
        Ok(Value::Obj(vm.memory_buffer(&m)))
    });
    let (_, p) = class(vm, "Table", 1, new_table, Proto::WasmTable);
    visible(vm, p, &[("grow", 1, table_grow), ("set", 1, table_set), ("get", 1, table_get)]);
    vm.getter(p, "length", |vm, c| {
        let t = this_table(vm, c)?;
        let n = t.length();
        index_value(&t.limits, n as u64).map(Ok).unwrap_or_else(|| Ok(Value::from(n)))
    });
    let (_, p) = class(vm, "Global", 1, new_global, Proto::WasmGlobal);
    visible(vm, p, &[("valueOf", 0, global_value)]);
    let key = vm.heap.key("value");
    vm.accessor(p, key, "value", global_value, Some(set_global));
    let (_, _) = class(vm, "Tag", 1, new_tag, Proto::WasmTag);
    let (_, p) = class(vm, "Exception", 2, new_exception, Proto::WasmException);
    visible(vm, p, &[("getArg", 2, get_arg), ("is", 1, is_exception)]);
    for name in ["exports", "buffer", "length", "value"] {
        let key = vm.heap.key(name);
        for p in [Proto::WasmInstance, Proto::WasmMemory, Proto::WasmTable, Proto::WasmGlobal] {
            let p = vm.proto(p);
            if let Some(s) = vm.heap.find(p, key) {
                vm.heap.put(p, key, s.value, Flags::CONFIGURABLE.set(Flags::ENUMERABLE, true));
            }
        }
    }
    let error = vm.global_value("Error");
    let base = vm.proto(Proto::Error);
    let errors: [(&str, Proto, Native); 3] = [
        ("CompileError", Proto::WasmCompileError, |vm, c| super::basic::make_error(vm, c, Proto::WasmCompileError)),
        ("LinkError", Proto::WasmLinkError, |vm, c| super::basic::make_error(vm, c, Proto::WasmLinkError)),
        ("RuntimeError", Proto::WasmRuntimeError, |vm, c| super::basic::make_error(vm, c, Proto::WasmRuntimeError)),
    ];
    for (name, p, f) in errors {
        let proto = vm.proto(p);
        let c = vm.constructor_for(name, 1, f, proto);
        vm.heap.set_proto(c, error.as_obj());
        vm.heap.set_proto(proto, Some(base));
        vm.define_hidden(proto, k::NAME, Value::str(name));
        vm.define_hidden(proto, k::MESSAGE, Value::str(""));
        let key = vm.heap.key(name);
        vm.heap.put(o, key, Value::Obj(c), Flags::HIDDEN);
    }
    let tag = vm.script_tag();
    let key = vm.heap.key("JSTag");
    vm.heap.put(o, key, Value::Obj(tag), Flags::HIDDEN);
    o
}

/// Functions that show up when somebody lists the properties.
fn visible(vm: &mut Vm, o: Obj, all: &[(&str, u32, Native)]) {
    for (name, n, f) in all {
        let f = vm.native(name, *n, *f);
        let key = vm.heap.key(name);
        vm.heap.put(o, key, Value::Obj(f), Flags::ALL);
    }
}

fn this(vm: &mut Vm, c: Call, name: &str, is: impl Fn(&Thing) -> bool) -> Res<Obj> {
    let v = vm.this(c);
    match (vm.thing(&v), &v) {
        (Some(t), Value::Obj(o)) if is(t) => Ok(*o),
        _ => Err(vm.type_error(&format!("Receiver is not a WebAssembly.{name}"))),
    }
}

fn this_memory(vm: &mut Vm, c: Call) -> Res<(Obj, Rc<Memory>)> {
    let o = this(vm, c, "Memory", |t| matches!(t, Thing::Memory(_)))?;
    let Some(Thing::Memory(m)) = vm.thing(&Value::Obj(o)) else { return Err(Value::Undefined) };
    Ok((o, m.clone()))
}

fn this_table(vm: &mut Vm, c: Call) -> Res<Rc<Table>> {
    let o = this(vm, c, "Table", |t| matches!(t, Thing::Table(_)))?;
    let Some(Thing::Table(m)) = vm.thing(&Value::Obj(o)) else { return Err(Value::Undefined) };
    Ok(m.clone())
}

fn this_global(vm: &mut Vm, c: Call) -> Res<Rc<Global>> {
    let o = this(vm, c, "Global", |t| matches!(t, Thing::Global(_)))?;
    let Some(Thing::Global(m)) = vm.thing(&Value::Obj(o)) else { return Err(Value::Undefined) };
    Ok(m.clone())
}

fn as_tag(vm: &mut Vm, v: &Value, what: &str) -> Res<Rc<Tag>> {
    match vm.thing(v) {
        Some(Thing::Tag(t)) => Ok(t.clone()),
        _ => Err(vm.type_error(&format!("{what}: Argument 0 must be a WebAssembly tag"))),
    }
}

// ---- Modules ----

/// The bytes of a buffer or a view.
fn bytes(vm: &mut Vm, v: &Value, what: &str) -> Res<Vec<u8>> {
    let o = v.as_obj();
    let found = o.and_then(|o| match vm.heap.kind(o) {
        Kind::Buffer(b) => Some(b.to_vec()),
        Kind::Shared(_) => None,
        _ => {
            let v = vm.view(o)?;
            let Kind::Buffer(b) = vm.heap.kind(v.buffer) else { return None };
            b.get(v.offset..v.offset + v.len * v.e.size()).map(<[u8]>::to_vec)
        }
    });
    match found {
        Some(b) => Ok(b),
        None => Err(vm.type_error(&format!("{what}: Argument 0 must be a buffer source"))),
    }
}

impl Vm {
    pub fn module_error(&mut self, what: &str, w: &Wrong) -> Value {
        self.error(Proto::WasmCompileError, &format!("{what}: {} @+{}", w.what, w.at))
    }

    pub fn module_object(&mut self, m: Arc<Module>) -> Obj {
        self.new_object(Proto::WasmModule, Kind::Wasm(Thing::Module(m)))
    }

    pub fn module_of(&self, v: &Value) -> Option<Arc<Module>> {
        match self.thing(v)? {
            Thing::Module(m) => Some(m.clone()),
            _ => None,
        }
    }

    /// Makes an instance with the imports of a script, as `new Instance`.
    pub fn new_wasm_instance(&mut self, m: &Arc<Module>, given: &Value, what: &str) -> Res<Obj> {
        if !m.imports.is_empty() && given.as_obj().is_none() {
            return Err(self.type_error(&format!("{what}: Imports argument must be present and must be an object")));
        }
        self.scoped(&[], |vm| {
            let mut values = Vec::with_capacity(m.imports.len());
            for (i, x) in m.imports.iter().enumerate() {
                let Value::Obj(o) = given else { break };
                let key = vm.heap.key(&x.from);
                let part = vm.get(*o, key)?;
                let Value::Obj(part) = part else {
                    let text = format!("{what}: Import #{i} \"{}\": module is not an object or function", x.from);
                    return Err(vm.type_error(&text));
                };
                let key = vm.heap.key(&x.name);
                let v = vm.get(part, key)?;
                vm.keep(v.clone());
                values.push(v);
            }
            let o = vm.instantiate(m, &values, what)?;
            let all = vm.alloc(None, Kind::Ordinary);
            for (name, out) in &m.exports {
                let v = vm.export(o, *out);
                let key = vm.heap.key(name);
                vm.heap.put(all, key, v, Flags::ENUMERABLE);
            }
            vm.heap.restrict(all, true);
            // Scripts never see this name.
            vm.heap.put(o, k::SPARSE, Value::Obj(all), Flags::NONE);
            Ok(o)
        })
    }
}

fn new_module(vm: &mut Vm, c: Call) -> Res {
    needs_new(vm, c, "Module")?;
    let v = vm.arg(c, 0);
    let b = bytes(vm, &v, "WebAssembly.Module()")?;
    if let Some(Err(why)) = vm.guard.map(|g| g(vm, None)) {
        return Err(vm.error(Proto::WasmCompileError, &format!("WebAssembly.Module(): {why}")));
    }
    match Module::shared(&b) {
        Ok(m) => vm.new_for(c, Proto::WasmModule, Kind::Wasm(Thing::Module(m))).map(Value::Obj),
        Err(w) => Err(vm.module_error("WebAssembly.Module()", &w)),
    }
}

fn needs_new(vm: &mut Vm, c: Call, name: &str) -> Res<()> {
    if c.new_target.is_some() {
        return Ok(());
    }
    Err(vm.type_error(&format!("WebAssembly.{name} must be invoked with 'new'")))
}

fn new_instance(vm: &mut Vm, c: Call) -> Res {
    needs_new(vm, c, "Instance")?;
    let (v, given) = (vm.arg(c, 0), vm.arg(c, 1));
    let what = "WebAssembly.Instance()";
    let Some(m) = vm.module_of(&v) else {
        return Err(vm.type_error(&format!("{what}: Argument 0 must be a WebAssembly.Module")));
    };
    if !given.is_undefined() && given.as_obj().is_none() {
        return Err(vm.type_error(&format!("{what}: Argument 1 must be an object")));
    }
    let o = vm.new_wasm_instance(&m, &given, what)?;
    if let Some(n) = c.new_target.filter(|n| *n != c.callee) {
        let proto = vm.proto_from(n, Proto::WasmInstance)?;
        vm.heap.set_proto(o, Some(proto));
    }
    Ok(Value::Obj(o))
}

fn validate(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let b = bytes(vm, &v, "WebAssembly.validate()")?;
    Ok(Value::Bool(Module::shared(&b).is_ok()))
}

/// A promise for what `f` gives.
fn promised(vm: &mut Vm, f: impl FnOnce(&mut Vm) -> Res) -> Res {
    let p = vm.new_promise();
    match f(vm) {
        Ok(v) => vm.resolve_promise(p, v),
        Err(e) => vm.reject_promise(p, e),
    }
    Ok(Value::Obj(p))
}

// The page has better ones, which do the work elsewhere.
fn compile(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    promised(vm, |vm| {
        let b = bytes(vm, &v, "WebAssembly.compile()")?;
        match Module::shared(&b) {
            Ok(m) => Ok(Value::Obj(vm.module_object(m))),
            Err(w) => Err(vm.module_error("WebAssembly.compile()", &w)),
        }
    })
}

fn instantiate(vm: &mut Vm, c: Call) -> Res {
    let (v, given) = (vm.arg(c, 0), vm.arg(c, 1));
    promised(vm, |vm| {
        let what = "WebAssembly.instantiate()";
        if !given.is_undefined() && given.as_obj().is_none() {
            return Err(vm.type_error(&format!("{what}: Argument 1 must be an object")));
        }
        if let Some(m) = vm.module_of(&v) {
            return vm.new_wasm_instance(&m, &given, what).map(Value::Obj);
        }
        let b = bytes(vm, &v, what)?;
        let m = Module::shared(&b).map_err(|w| vm.module_error(what, &w))?;
        let module = vm.module_object(m.clone());
        let instance = vm.new_wasm_instance(&m, &given, what)?;
        let o = vm.plain_object();
        for (name, x) in [("module", module), ("instance", instance)] {
            let key = vm.heap.key(name);
            vm.heap.put(o, key, Value::Obj(x), Flags::ALL);
        }
        Ok(Value::Obj(o))
    })
}

fn first_module(vm: &mut Vm, c: Call, what: &str) -> Res<Arc<Module>> {
    let v = vm.arg(c, 0);
    vm.module_of(&v)
        .ok_or_else(|| vm.type_error(&format!("WebAssembly.Module.{what}(): Argument 0 must be a WebAssembly.Module")))
}

fn described(vm: &mut Vm, all: &[(&str, &str)]) -> Value {
    let o = vm.plain_object();
    for (k, v) in all {
        let key = vm.heap.key(k);
        let v = vm.text(*v);
        vm.heap.put(o, key, v, Flags::ALL);
    }
    Value::Obj(o)
}

fn exports(vm: &mut Vm, c: Call) -> Res {
    let m = first_module(vm, c, "exports")?;
    let one = |vm: &mut Vm, (name, out): &(Box<str>, Out)| {
        let kind = match out {
            Out::Func(_) => "function",
            Out::Table(_) => "table",
            Out::Memory(_) => "memory",
            Out::Global(_) => "global",
            Out::Tag(_) => "tag",
        };
        described(vm, &[("name", name), ("kind", kind)])
    };
    let all = m.exports.iter().map(|e| one(vm, e)).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

fn imports(vm: &mut Vm, c: Call) -> Res {
    let m = first_module(vm, c, "imports")?;
    let mut all = Vec::new();
    for x in &m.imports {
        let kind = match x.item {
            Item::Func(_) => "function",
            Item::Table(_) => "table",
            Item::Memory(_) => "memory",
            Item::Global(_) => "global",
            Item::Tag(_) => "tag",
        };
        all.push(described(vm, &[("module", &x.from), ("name", &x.name), ("kind", kind)]));
    }
    Ok(Value::Obj(vm.new_array(all)))
}

fn customs(vm: &mut Vm, c: Call) -> Res {
    let m = first_module(vm, c, "customSections")?;
    let name = vm.arg(c, 1);
    if name.is_undefined() {
        return Err(vm.type_error("WebAssembly.Module.customSections(): Argument 1 is required"));
    }
    let name = vm.to_str(&name)?.to_text();
    let mut all = Vec::new();
    for (_, r) in m.customs.iter().filter(|(n, _)| **n == *name) {
        let b = m.bytes[r.clone()].to_vec();
        all.push(Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(b.into()))));
    }
    Ok(Value::Obj(vm.new_array(all)))
}

// ---- Memories, tables, variables ----

/// A whole number in a range, as the interface wants it.
fn whole(vm: &mut Vm, v: &Value, what: &str, max: f64) -> Res<u64> {
    let n = vm.to_number(v)?;
    if !n.is_finite() || n.trunc() < 0.0 || n.trunc() > max {
        return Err(vm.type_error(&format!("{what} must be a number in the range 0 to {max}")));
    }
    Ok(n.trunc() as u64)
}

const U32: f64 = 4_294_967_295.0;

/// An index, which is a `BigInt` for those with wide addresses.
fn index_of(vm: &mut Vm, l: &Limits, v: &Value, what: &str) -> Res<u64> {
    if !l.wide {
        return whole(vm, v, what, U32);
    }
    let n = vm.to_bigint(v)?;
    match n.to_i128().and_then(|n| u64::try_from(n).ok()) {
        Some(n) => Ok(n),
        None => Err(vm.type_error(&format!("{what} is out of range"))),
    }
}

fn index_value(l: &Limits, n: u64) -> Option<Value> {
    l.wide.then(|| Value::BigInt(Rc::new(crate::bigint::BigInt::from_u64(n))))
}

fn descriptor(vm: &mut Vm, c: Call, what: &str) -> Res<Obj> {
    let v = vm.arg(c, 0);
    v.as_obj().ok_or_else(|| vm.type_error(&format!("{what}: Argument 0 must be a descriptor")))
}

fn property(vm: &mut Vm, o: Obj, name: &str) -> Res {
    let key = vm.heap.key(name);
    vm.get(o, key)
}

/// `address`, `initial` or `minimum`, and `maximum`.
fn limits_of(vm: &mut Vm, d: Obj, what: &str) -> Res<Limits> {
    let v = property(vm, d, "address")?;
    let wide = if v.is_undefined() {
        false
    } else {
        match vm.to_str(&v)?.to_text().as_str() {
            "i32" => false,
            "i64" => true,
            _ => return Err(vm.type_error(&format!("{what}: Unknown address type; pass 'i32' or 'i64'"))),
        }
    };
    let own = Limits { min: 0, max: None, wide };
    let v = property(vm, d, "initial")?;
    if v.is_undefined() {
        return Err(vm.type_error(&format!("{what}: Property 'initial' is required")));
    }
    let min = index_of(vm, &own, &v, &format!("{what}: Property 'initial'"))?;
    let v = property(vm, d, "maximum")?;
    let max =
        if v.is_undefined() { None } else { Some(index_of(vm, &own, &v, &format!("{what}: Property 'maximum'"))?) };
    if max.is_some_and(|m| m < min) {
        return Err(vm.range_error(&format!("{what}: Property 'maximum' is lower than 'initial'")));
    }
    Ok(Limits { min, max, wide })
}

fn new_memory(vm: &mut Vm, c: Call) -> Res {
    needs_new(vm, c, "Memory")?;
    let what = "WebAssembly.Memory()";
    let d = descriptor(vm, c, what)?;
    let l = limits_of(vm, d, what)?;
    if l.min > 65536 || l.max.is_some_and(|m| m > if l.wide { 1 << 48 } else { 65536 }) {
        return Err(vm.range_error(&format!("{what}: size is above the upper bound of 65536 pages")));
    }
    if property(vm, d, "shared")?.truthy() {
        return Err(vm.type_error(&format!("{what}: shared memories are not available")));
    }
    let o = vm.new_for(c, Proto::WasmMemory, Kind::Ordinary)?;
    vm.new_memory(l, Some(o)).map(Value::Obj)
}

fn memory_grow(vm: &mut Vm, c: Call) -> Res {
    let (o, m) = this_memory(vm, c)?;
    let v = vm.arg(c, 0);
    let by = index_of(vm, &m.limits, &v, "WebAssembly.Memory.grow(): Argument 0")?;
    match vm.grow_memory(o, &m, by) {
        Some(n) => Ok(index_value(&m.limits, n).unwrap_or(Value::Num(n as f64))),
        None => Err(vm.range_error("WebAssembly.Memory.grow(): Unable to grow instance memory")),
    }
}

fn type_named(vm: &mut Vm, v: &Value, refs: bool, what: &str) -> Res<ValType> {
    let t = vm.to_str(v)?.to_text();
    Ok(match t.as_str() {
        "anyfunc" | "funcref" => ValType::Func,
        "externref" => ValType::Extern,
        "i32" if !refs => ValType::I32,
        "i64" if !refs => ValType::I64,
        "f32" if !refs => ValType::F32,
        "f64" if !refs => ValType::F64,
        "v128" if !refs => ValType::V128,
        "exnref" => ValType::Exn,
        _ => return Err(vm.type_error(&format!("{what} must be a WebAssembly type"))),
    })
}

/// What stands where a script gave nothing.
fn nothing(vm: &mut Vm, t: ValType) -> Res<crate::wasm::run::Slot> {
    match t {
        ValType::Extern => vm.value_slot(t, &Value::Undefined),
        _ => Ok(Default::default()),
    }
}

fn new_table(vm: &mut Vm, c: Call) -> Res {
    needs_new(vm, c, "Table")?;
    let what = "WebAssembly.Table()";
    let d = descriptor(vm, c, what)?;
    let v = property(vm, d, "element")?;
    let of = type_named(vm, &v, true, &format!("{what}: Descriptor property 'element'"))?;
    let l = limits_of(vm, d, what)?;
    let o = vm.new_for(c, Proto::WasmTable, Kind::Ordinary)?;
    let first = if vm.args(c).len() > 1 { given(vm, c, 1, of)? } else { nothing(vm, of)? };
    vm.new_table(of, l, first, Some(o)).map(Value::Obj)
}

/// An argument for a table; `undefined` is what a missing one is.
fn given(vm: &mut Vm, c: Call, i: usize, of: ValType) -> Res<crate::wasm::run::Slot> {
    let v = vm.arg(c, i);
    if v.is_undefined() && of != ValType::Extern && vm.args(c).len() <= i {
        return nothing(vm, of);
    }
    vm.value_slot(of, &v)
}

fn table_get(vm: &mut Vm, c: Call) -> Res {
    let t = this_table(vm, c)?;
    let v = vm.arg(c, 0);
    let i = index_of(vm, &t.limits, &v, "WebAssembly.Table.get(): Argument 0")?;
    match vm.table_get(&t, i)? {
        Some(v) => Ok(v),
        None => Err(vm.range_error("WebAssembly.Table.get(): invalid address in table")),
    }
}

fn table_set(vm: &mut Vm, c: Call) -> Res {
    let t = this_table(vm, c)?;
    let v = vm.arg(c, 0);
    let i = index_of(vm, &t.limits, &v, "WebAssembly.Table.set(): Argument 0")?;
    let v = given(vm, c, 1, t.of)?;
    if vm.table_set(&t, i, v) {
        return Ok(Value::Undefined);
    }
    Err(vm.range_error("WebAssembly.Table.set(): invalid address in table"))
}

fn table_grow(vm: &mut Vm, c: Call) -> Res {
    let t = this_table(vm, c)?;
    let v = vm.arg(c, 0);
    let by = index_of(vm, &t.limits, &v, "WebAssembly.Table.grow(): Argument 0")?;
    let v = given(vm, c, 1, t.of)?;
    match vm.table_grow(&t, by, v) {
        Some(n) => Ok(index_value(&t.limits, n).unwrap_or(Value::Num(n as f64))),
        None => Err(vm.range_error("WebAssembly.Table.grow(): failed to grow table")),
    }
}

fn new_global(vm: &mut Vm, c: Call) -> Res {
    needs_new(vm, c, "Global")?;
    let what = "WebAssembly.Global()";
    let d = descriptor(vm, c, what)?;
    let mutable = property(vm, d, "mutable")?.truthy();
    let v = property(vm, d, "value")?;
    let of = type_named(vm, &v, false, &format!("{what}: Descriptor property 'value'"))?;
    if of == ValType::V128 || of == ValType::Exn {
        return Err(vm.type_error(&format!("{what}: this type has no values in JavaScript")));
    }
    let o = vm.new_for(c, Proto::WasmGlobal, Kind::Ordinary)?;
    let v = vm.arg(c, 1);
    let v = if v.is_undefined() && (of != ValType::Extern || vm.args(c).len() < 2) {
        nothing(vm, of)?
    } else {
        vm.value_slot(of, &v)?
    };
    Ok(Value::Obj(vm.new_global(GlobalType { of, mutable }, v, Some(o))))
}

fn global_value(vm: &mut Vm, c: Call) -> Res {
    let g = this_global(vm, c)?;
    vm.global_get(&g)
}

fn set_global(vm: &mut Vm, c: Call) -> Res {
    let g = this_global(vm, c)?;
    if vm.args(c).is_empty() {
        return Err(vm.type_error("set WebAssembly.Global.value: Argument 0 is required"));
    }
    if !g.of.mutable {
        return Err(vm.type_error("set WebAssembly.Global.value: Can't set the value of an immutable global."));
    }
    let v = vm.arg(c, 0);
    vm.global_set(&g, &v)?;
    Ok(Value::Undefined)
}

// ---- Exceptions ----

fn new_tag(vm: &mut Vm, c: Call) -> Res {
    needs_new(vm, c, "Tag")?;
    let what = "WebAssembly.Tag()";
    let d = v_object(vm, c, 0, &format!("{what}: Argument 0 must be a tag type"))?;
    let v = property(vm, d, "parameters")?;
    if v.as_obj().is_none() {
        return Err(vm.type_error(&format!("{what}: Argument 0 must be a tag type with 'parameters'")));
    }
    let list = vm.collect_items(&v)?;
    let mut params = Vec::new();
    for v in list {
        params.push(type_named(vm, &v, false, &format!("{what}: parameter types"))?);
    }
    let o = vm.new_for(c, Proto::WasmTag, Kind::Ordinary)?;
    vm.new_tag(params.into(), o);
    Ok(Value::Obj(o))
}

fn v_object(vm: &mut Vm, c: Call, i: usize, why: &str) -> Res<Obj> {
    vm.arg(c, i).as_obj().ok_or_else(|| vm.type_error(why))
}

fn new_exception(vm: &mut Vm, c: Call) -> Res {
    needs_new(vm, c, "Exception")?;
    let what = "WebAssembly.Exception()";
    let v = vm.arg(c, 0);
    let tag = as_tag(vm, &v, what)?;
    let own = vm.script_tag();
    if v.as_obj() == Some(own) {
        return Err(vm.type_error(&format!("{what}: Argument 0 cannot be WebAssembly.JSTag")));
    }
    v_object(vm, c, 1, &format!("{what}: Argument 1 must be iterable"))?;
    let v = vm.arg(c, 1);
    let list = vm.collect_items(&v)?;
    if list.len() != tag.of.params.len() {
        return Err(vm.type_error(&format!("{what}: Number of exception values does not match signature length")));
    }
    let mut values = Vec::new();
    for (t, v) in tag.of.params.iter().zip(&list) {
        values.push(vm.value_slot(*t, v)?);
    }
    let options = vm.arg(c, 2);
    let o = vm.new_for(c, Proto::WasmException, Kind::Ordinary)?;
    if let Value::Obj(x) = options
        && property(vm, x, "traceStack")?.truthy()
    {
        vm.add_stack(o);
    }
    vm.new_exception(tag, values, o);
    Ok(Value::Obj(o))
}

fn this_exception(vm: &mut Vm, c: Call) -> Res<(Rc<Tag>, Box<[crate::wasm::run::Slot]>)> {
    let o = this(vm, c, "Exception", |t| matches!(t, Thing::Exception(_)))?;
    let Some(Thing::Exception(x)) = vm.thing(&Value::Obj(o)) else { return Err(Value::Undefined) };
    Ok((x.tag.clone(), x.values.clone()))
}

fn is_exception(vm: &mut Vm, c: Call) -> Res {
    let (own, _) = this_exception(vm, c)?;
    let v = vm.arg(c, 0);
    let tag = as_tag(vm, &v, "WebAssembly.Exception.is()")?;
    Ok(Value::Bool(Rc::ptr_eq(&own, &tag)))
}

fn get_arg(vm: &mut Vm, c: Call) -> Res {
    let (own, values) = this_exception(vm, c)?;
    let what = "WebAssembly.Exception.getArg()";
    let v = vm.arg(c, 0);
    let tag = as_tag(vm, &v, what)?;
    let v = vm.arg(c, 1);
    let i = whole(vm, &v, &format!("{what}: Index"), U32)? as usize;
    if !Rc::ptr_eq(&own, &tag) {
        return Err(vm.type_error(&format!("{what}: First argument does not match the exception tag")));
    }
    match own.of.params.get(i) {
        Some(t) => vm.slot_value(*t, values[i]),
        None => Err(vm.range_error(&format!("{what}: Index must be convertible to a valid number"))),
    }
}
