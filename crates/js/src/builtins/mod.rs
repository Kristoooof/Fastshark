//! Everything a page finds without loading it.

use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Key, Obj, Str, Value};
use crate::vm::{Call, Vm};

mod array;
mod basic;
pub(crate) mod buffer;
mod collections;
mod date;
mod dispose;
pub(crate) mod function;
pub(crate) mod helpers;
mod iterator;
mod json;
mod number;
mod object;
mod promise;
pub(crate) mod regexp;
mod string;
pub(crate) mod temporal;
pub(crate) mod typed;
mod wasm;
pub mod zones;

pub fn install(vm: &mut Vm) {
    vm.scoped(&[], |vm| {
        // Who inherits from whom, where it is not `Object.prototype`.
        let parents: &[(Proto, &[Proto])] = &[
            (
                Proto::Error,
                &[
                    Proto::TypeError,
                    Proto::RangeError,
                    Proto::SyntaxError,
                    Proto::ReferenceError,
                    Proto::EvalError,
                    Proto::UriError,
                    Proto::AggregateError,
                    Proto::SuppressedError,
                ],
            ),
            (
                Proto::Iterator,
                &[
                    Proto::ArrayIterator,
                    Proto::MapIterator,
                    Proto::SetIterator,
                    Proto::StringIterator,
                    Proto::RegExpStringIterator,
                    Proto::Generator,
                    Proto::IteratorHelper,
                    Proto::WrappedIterator,
                ],
            ),
            (Proto::AsyncIterator, &[Proto::AsyncGenerator]),
            (Proto::Function, &[Proto::GeneratorFunction, Proto::AsyncGeneratorFunction, Proto::AsyncFunction]),
            (
                Proto::TypedArray,
                &[
                    Proto::I8,
                    Proto::U8,
                    Proto::U8Clamped,
                    Proto::I16,
                    Proto::U16,
                    Proto::I32,
                    Proto::U32,
                    Proto::F16,
                    Proto::F32,
                    Proto::F64,
                    Proto::I64,
                    Proto::U64,
                ],
            ),
        ];
        for (parent, children) in parents {
            let parent = vm.proto(*parent);
            children.iter().for_each(|c| {
                let c = vm.proto(*c);
                vm.heap.set_proto(c, Some(parent));
            });
        }
        function::install(vm);
        object::install(vm);
        basic::install(vm);
        array::install(vm);
        iterator::install(vm);
        helpers::install(vm);
        collections::install(vm);
        promise::install(vm);
        string::install(vm);
        regexp::install(vm);
        number::install(vm);
        json::install(vm);
        date::install(vm);
        temporal::install(vm);
        buffer::install(vm);
        typed::install(vm);
        dispose::install(vm);
        wasm::install(vm);
        let global = Value::Obj(vm.global);
        vm.set_global_value("globalThis", global);
    });
}

fn show_field(vm: &mut Vm, c: Call) -> Res {
    let Kind::Native(f) = vm.heap.kind(c.callee) else { return Ok(Value::Undefined) };
    let Some(Field(place, key)) = f.field else { return Ok(Value::Undefined) };
    let inner = vm.this(c).as_obj().and_then(|o| vm.heap.find(o, place)).and_then(|s| s.value.as_obj());
    match inner {
        Some(o) => vm.get(o, key),
        None => Err(vm.type_error("Illegal invocation")),
    }
}

impl Vm {
    pub fn native(&mut self, name: &str, length: u32, f: Native) -> Obj {
        self.native_with(name, length, f, Vec::new())
    }

    /// Adds a function to an object.
    pub fn method(&mut self, o: Obj, name: &str, length: u32, f: Native) -> Obj {
        let key = self.heap.key(name);
        self.method_at(o, key, name, length, f)
    }

    pub fn method_at(&mut self, o: Obj, key: Key, name: &str, length: u32, f: Native) -> Obj {
        let f = self.native(name, length, f);
        self.heap.put(o, key, Value::Obj(f), Flags::HIDDEN);
        f
    }

    pub fn methods(&mut self, o: Obj, all: &[(&str, u32, Native)]) {
        for (name, length, f) in all {
            self.method(o, name, *length, *f);
        }
    }

    /// Tells machine code about a method.
    pub(crate) fn knows(&mut self, o: Obj, name: &str, what: crate::jit::Known) {
        let key = self.heap.key(name);
        if let Ok(Value::Obj(f)) = self.get(o, key) {
            self.known.insert(f, what);
        }
    }

    pub fn accessor(&mut self, o: Obj, key: Key, name: &str, get: Native, set: Option<Native>) {
        let g = self.native(&format!("get {name}"), 0, get);
        let s = set.map(|s| self.native(&format!("set {name}"), 1, s));
        self.heap.put(o, key, Value::accessor(Some(g), s), Flags::CONFIGURABLE);
    }

    /// A name for properties that scripts never see.
    pub fn private_key(&mut self, name: &str) -> Key {
        let key = self.heap.atoms.private(crate::value::Str::new(name));
        self.heap.atoms.pin(key);
        key
    }

    pub fn getter(&mut self, o: Obj, name: &str, get: Native) {
        let key = self.heap.key(name);
        self.accessor(o, key, name, get, None);
    }

    /// A function of a built-in class only works with objects that come from
    /// there, or from what several of its owners have in common.
    pub fn belongs(&mut self, f: Obj, home: Obj) {
        let Kind::Function(c) = self.heap.kind(f) else { return };
        use crate::ast::FunctionKind::{Getter, Method, Setter};
        if !c.code.code.source.is_platform || !matches!(c.code.code.kind, Method | Getter | Setter) {
            return;
        }
        // It stands for something that is only made when it is asked for.
        if self.faces.is_some_and(|k| self.heap.has(f, k)) {
            return;
        }
        let old = c.home.filter(|_| c.extra == Extra::Own);
        let above = |vm: &Vm, o: Obj| std::iter::successors(Some(o), |o| vm.heap.proto(*o)).collect::<Vec<_>>();
        let all = above(self, home);
        let home = match old {
            Some(o) => above(self, o).into_iter().find(|o| all.contains(o)).unwrap_or(home),
            None => home,
        };
        if let Kind::Function(c) = self.heap.kind_mut(f) {
            (c.home, c.extra) = (Some(home), Extra::Own);
        }
    }

    /// A getter for something that objects of a class keep to themselves, see
    /// [`Field`].
    pub fn field(&mut self, o: Obj, place: Key, name: &str, inner: &str) {
        let (key, inner) = (self.heap.key(name), self.heap.key(inner));
        self.heap.atoms.pin(inner);
        let g = self.native(&format!("get {name}"), 0, show_field);
        if let Kind::Native(n) = self.heap.kind_mut(g) {
            n.field = Some(Field(place, inner));
        }
        self.heap.put(o, key, Value::accessor(Some(g), None), Flags::CONFIGURABLE.set(Flags::ENUMERABLE, true));
    }

    /// Gives the getter that is there already a short way.
    pub fn quicken(&mut self, o: Obj, name: &str, quick: Quick) {
        let key = self.heap.key(name);
        if let Some(Value::Accessor(Some(g), _)) = self.heap.find(o, key).map(|s| s.value)
            && let Kind::Native(n) = self.heap.kind_mut(g.obj())
        {
            n.quick = Some(quick);
        }
    }

    /// A value that cannot be changed, like `Math.PI`.
    pub fn constant(&mut self, o: Obj, name: &str, v: Value) {
        let key = self.heap.key(name);
        self.heap.put(o, key, v, Flags::NONE);
    }

    pub fn tag(&mut self, o: Obj, name: &str) {
        self.heap.put(o, k::TO_STRING_TAG, Value::str(name), Flags::CONFIGURABLE);
    }

    pub fn set_global_value(&mut self, name: &str, v: Value) {
        let key = self.heap.key(name);
        let global = self.global;
        self.heap.put(global, key, v, Flags::HIDDEN);
    }

    pub(crate) fn global_value(&mut self, name: &str) -> Value {
        let key = self.heap.key(name);
        self.heap.find(self.global, key).map(|s| s.value).unwrap_or_default()
    }

    /// A constructor for objects with prototype `proto`.
    pub fn constructor_for(&mut self, name: &str, length: u32, f: Native, proto: Obj) -> Obj {
        let c = self.native(name, length, f);
        self.heap.make_unique(c);
        self.heap.make_unique(proto);
        if let Kind::Native(n) = self.heap.kind_mut(c) {
            n.is_constructor = true;
        }
        self.heap.put(c, k::PROTOTYPE, Value::Obj(proto), Flags::NONE);
        self.heap.put(proto, k::CONSTRUCTOR, Value::Obj(c), Flags::HIDDEN);
        c
    }

    /// The same, as a global variable.
    pub fn constructor(&mut self, name: &str, length: u32, f: Native, proto: Proto) -> Obj {
        let p = self.proto(proto);
        let c = self.constructor_for(name, length, f, p);
        self.set_global_value(name, Value::Obj(c));
        c
    }

    /// The constructor for something like `o`; `None` means the usual one.
    pub fn species(&mut self, o: Obj, default: Proto) -> Res<Option<Value>> {
        let c = self.get(o, k::CONSTRUCTOR)?;
        if c.is_undefined() {
            return Ok(None);
        }
        let Value::Obj(x) = c else { return Err(self.type_error("constructor is not an object")) };
        let s = self.get(x, k::SPECIES)?;
        let p = self.proto(default);
        let usual = self.heap.find(p, k::CONSTRUCTOR).map(|s| s.value);
        if s.is_nullish() || usual.is_some_and(|u| u.strict_eq(&s)) && self.is_usual(&s, default) {
            return Ok(None);
        }
        if self.is_constructor(&s) { Ok(Some(s)) } else { Err(self.type_error("Symbol.species is not a constructor")) }
    }

    /// Whether lists of this constructor get others from it.
    pub(crate) fn array_species_is_usual(&self, array: &Value) -> bool {
        let found = array.as_obj().and_then(|o| self.heap.find(o, k::SPECIES)).map(|s| s.value);
        match (found, &self.array_species) {
            (Some(Value::Accessor(a, _)), Value::Accessor(b, _)) => a == *b,
            _ => false,
        }
    }

    /// Whether this is the constructor of the same name in another realm.
    pub(crate) fn is_foreign(&self, c: &Value, name: Proto) -> bool {
        let Value::Obj(c) = c else { return false };
        let Kind::Native(n) = self.heap.kind(*c) else { return false };
        let Some(other) = self.realms.get(n.realm as usize).filter(|_| n.realm != self.realm) else { return false };
        self.heap.find(*c, k::PROTOTYPE).is_some_and(|s| s.value.as_obj() == Some(other.protos[name as usize]))
    }

    /// Whether this is a built-in constructor with this prototype.
    pub(crate) fn is_usual(&self, c: &Value, default: Proto) -> bool {
        let Value::Obj(c) = c else { return false };
        let p = Value::Obj(self.proto(default));
        matches!(self.heap.kind(*c), Kind::Native(_))
            && self.heap.find(*c, k::PROTOTYPE).is_some_and(|s| s.value.strict_eq(&p))
    }

    pub fn get_index_v(&mut self, v: &Value, i: usize) -> Res {
        let o = self.to_object(v)?;
        self.get_index(o, i)
    }

    /// `this` as an object.
    pub fn this_object(&mut self, c: Call) -> Res<Obj> {
        let this = self.this(c);
        if let Value::Obj(o) = this {
            return Ok(o);
        }
        self.to_object(&this)
    }

    pub fn callback(&mut self, c: Call, i: usize) -> Res {
        let f = self.arg(c, i);
        if self.is_callable(&f) {
            return Ok(f);
        }
        let what = self.display(&f);
        Err(self.type_error(&format!("{what} is not a function")))
    }

    pub fn needs_new(&mut self, c: Call, name: &str) -> Res<()> {
        if c.new_target.is_some() {
            return Ok(());
        }
        Err(self.type_error(&format!("Class constructor {name} cannot be invoked without 'new'")))
    }

    pub fn wrong_this(&mut self, name: &str) -> Value {
        self.type_error(&format!("{name} called on incompatible receiver"))
    }

    pub fn text(&mut self, s: impl Into<String>) -> Value {
        Value::Str(Str::new(&s.into()))
    }
}

/// For `Symbol.species`.
pub(crate) fn return_this(vm: &mut Vm, c: Call) -> Res {
    Ok(vm.this(c))
}
