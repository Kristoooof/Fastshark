//! Reading and writing properties, with everything that makes arrays,
//! functions, proxies and others special.

use crate::code::FunctionShape;
use crate::heap::{Flags, Heap, NO_SHAPE, Slot};
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{AtomKind, Fun, Key, Obj, Str, Value};
use crate::vm::{LEXICAL, Vm};

/// What to change about a property. Missing parts stay as they are.
#[derive(Clone, Debug, Default)]
pub struct Descriptor {
    pub value: Option<Value>,
    pub get: Option<Option<Obj>>,
    pub set: Option<Option<Obj>>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
}

impl Descriptor {
    pub fn data(v: Value, f: Flags) -> Descriptor {
        Descriptor {
            value: Some(v),
            writable: Some(f.has(Flags::WRITABLE)),
            enumerable: Some(f.has(Flags::ENUMERABLE)),
            configurable: Some(f.has(Flags::CONFIGURABLE)),
            ..Default::default()
        }
    }

    fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }
}

/// The longest gap that is filled with holes instead of single properties.
const MAX_GAP: usize = 1 << 20;

/// In a `Site`, for objects that do not have the property at all.
pub const MISSING: u32 = u32::MAX;

/// Where the objects of a shape have a property.
#[derive(Clone, Copy)]
pub struct Place {
    key: Key,
    /// `Heap::generation` then; names get other numbers.
    generation: u32,
    site: Site,
}

impl Place {
    pub const EMPTY: Place = Place { key: k::LENGTH, generation: 0, site: Site::EMPTY };
}

pub const PLACES: usize = 8192;

/// Shape in a `Site` for a certain object that has a dictionary: `holder`.
/// `slot` is the number of the entry.
pub const DICTIONARY: u32 = NO_SHAPE - 3;

fn place(shape: u32, key: Key) -> usize {
    (shape.wrapping_mul(0x9E37_79B1) ^ key.number().wrapping_mul(0x85EB_CA77)) as usize >> 7 & (PLACES - 1)
}

impl Descriptor {
    /// Fills in what is missing.
    pub fn complete(&mut self) {
        let no = Some(false);
        if self.is_accessor() {
            self.get = self.get.or(Some(None));
            self.set = self.set.or(Some(None));
        } else {
            self.value.get_or_insert_default();
            self.writable = self.writable.or(no);
        }
        self.enumerable = self.enumerable.or(no);
        self.configurable = self.configurable.or(no);
    }

    /// Whether a property could be changed like this.
    pub fn fits(&self, extensible: bool, old: Option<&Slot>) -> bool {
        let Some(old) = old else { return extensible };
        if old.flags.has(Flags::CONFIGURABLE) {
            return true;
        }
        let same = |a: Option<bool>, f: Flags| a.is_none_or(|a| a == old.flags.has(f));
        if self.configurable == Some(true) || !same(self.enumerable, Flags::ENUMERABLE) {
            return false;
        }
        match &old.value {
            Value::Accessor(g, s) => {
                let is_data = self.value.is_some() || self.writable.is_some();
                !is_data
                    && self.get.is_none_or(|x| x == g.map(Fun::obj))
                    && self.set.is_none_or(|x| x == s.map(Fun::obj))
            }
            _ if self.is_accessor() => false,
            _ if old.flags.has(Flags::WRITABLE) => true,
            v => self.writable != Some(true) && self.value.as_ref().is_none_or(|x| x.same_value(v)),
        }
    }
}

impl Vm {
    // ---- Own properties ----

    /// Creates the properties of a function that most never need.
    pub fn materialize(&mut self, o: Obj) {
        if !std::mem::replace(&mut self.heap.get_mut(o).lazy, false) {
            return;
        }
        let Kind::Function(c) = self.heap.kind(o) else { return crate::builtins::temporal::fill(self, o) };
        let (code, realm) = (c.code().clone(), c.realm());
        self.heap.put(o, k::LENGTH, Value::Num(f64::from(code.length)), Flags::CONFIGURABLE);
        self.heap.put(o, k::NAME, Value::str(&code.name), Flags::CONFIGURABLE);
        let shape = FunctionShape::of(&code);
        if shape == FunctionShape::Plain {
            return;
        }
        let parent = match shape {
            FunctionShape::Generator => Proto::Generator,
            FunctionShape::AsyncGenerator => Proto::AsyncGenerator,
            _ => Proto::Object,
        };
        let parent = self.in_realm(realm, |vm| vm.proto(parent));
        let p = self.heap.alloc(Some(parent), Kind::Ordinary);
        if shape == FunctionShape::Constructor {
            self.heap.put(p, k::CONSTRUCTOR, Value::Obj(o), Flags::HIDDEN);
        }
        self.heap.put(o, k::PROTOTYPE, Value::Obj(p), Flags::WRITABLE);
    }

    fn element_flags(&self, o: Obj) -> Flags {
        let o = self.heap.get(o);
        Flags::ALL.set(Flags::CONFIGURABLE, !o.sealed).set(Flags::WRITABLE, !o.frozen)
    }

    /// The property itself, without looking at prototypes.
    pub fn get_own(&mut self, o: Obj, key: Key) -> Res<Option<Slot>> {
        let object = self.heap.get(o);
        if object.lazy
            && (matches!(key, k::LENGTH | k::NAME | k::PROTOTYPE) || !matches!(object.kind, Kind::Function(_)))
        {
            self.materialize(o);
        }
        match (&self.heap.get(o).kind, key.as_index()) {
            (Kind::Array(items) | Kind::Arguments(items), Some(i)) => {
                if let Some(v) = items.get(i as usize).filter(|v| !v.is_empty()) {
                    let value = crate::eval::unshared(self, v.clone());
                    return Ok(Some(Slot { value, flags: self.element_flags(o) }));
                }
            }
            (Kind::Array(items), None) if key == k::LENGTH => {
                let flags = Flags::NONE.set(Flags::WRITABLE, !self.length_is_fixed(o));
                return Ok(Some(Slot { value: Value::from(self.sparse_length(o).max(items.len())), flags }));
            }
            (Kind::Primitive(Value::Str(s)), Some(i)) if (i as usize) < s.len() => {
                let i = i as usize;
                return Ok(Some(Slot { value: Value::Str(s.slice(i, i + 1)), flags: Flags::ENUMERABLE }));
            }
            (Kind::Primitive(Value::Str(s)), None) if key == k::LENGTH => {
                return Ok(Some(Slot { value: Value::from(s.len()), flags: Flags::NONE }));
            }
            (Kind::Typed(_), _) => {
                if let Some(i) = self.typed_key(key) {
                    let v = i.and_then(|i| self.typed_get(o, i));
                    return Ok(v.map(|value| Slot { value, flags: Flags::ALL }));
                }
            }
            (Kind::Namespace(names), _) => {
                if let Some((_, c)) = names.iter().find(|n| n.0 == key) {
                    let value = self.heap.cell(*c).clone();
                    if value.is_empty() {
                        return Err(self.reference_error("Cannot access a module export before initialization"));
                    }
                    return Ok(Some(Slot { value, flags: Flags::ALL.set(Flags::CONFIGURABLE, false) }));
                }
            }
            (Kind::Proxy(..), _) => return self.proxy_get_own(o, key),
            (Kind::Host(HostClass { get: Some(get), .. }, _), _) => {
                if let Some(value) = get(self, o, key)? {
                    let value = self.keep(value);
                    return Ok(Some(Slot { value, flags: Flags::ALL }));
                }
            }
            _ => {}
        }
        let mut found = self.heap.find(o, key);
        if let Some(Slot { value: v @ Value::Cell(_), .. }) = &mut found {
            *v = crate::eval::unshared(self, v.clone());
        }
        Ok(found)
    }

    /// Arrays with far more length than elements keep it here.
    fn sparse_length(&self, o: Obj) -> usize {
        if self.heap.get(o).shape != NO_SHAPE {
            return 0;
        }
        match self.heap.find(o, k::SPARSE).map(|s| s.value) {
            Some(Value::Num(n)) => n as usize,
            _ => 0,
        }
    }

    pub fn get_proto(&mut self, o: Obj) -> Res<Option<Obj>> {
        if let Kind::Proxy(..) = self.heap.kind(o) {
            return self.proxy_get_proto(o);
        }
        Ok(self.heap.proto(o))
    }

    /// Returns false when that is not possible.
    pub fn set_proto(&mut self, o: Obj, proto: Option<Obj>) -> Res<bool> {
        if let Kind::Proxy(..) = self.heap.kind(o) {
            return self.proxy_set_proto(o, proto);
        }
        if self.heap.proto(o) == proto {
            return Ok(true);
        }
        if !self.heap.get(o).extensible || o == self.proto(crate::realm::Proto::Object) {
            return Ok(false);
        }
        let mut at = proto;
        while let Some(p) = at {
            if p == o {
                return Ok(false);
            }
            at = if let Kind::Proxy(..) = self.heap.kind(p) { None } else { self.heap.proto(p) };
        }
        self.heap.set_proto(o, proto);
        Ok(true)
    }

    // ---- Reading ----

    pub fn get(&mut self, o: Obj, key: Key) -> Res {
        self.get_with(o, key, &Value::Obj(o))
    }

    /// `receiver` is the `this` of getters.
    pub fn get_with(&mut self, o: Obj, key: Key, receiver: &Value) -> Res {
        let known = match self.known_place(o, key) {
            Some(v) => Some(v.cloned().unwrap_or_default()),
            None => match self.find_place(o, key) {
                Some(s) if s.slot == MISSING => Some(Value::Undefined),
                Some(s) => {
                    let holder = if s.holder == u32::MAX { o } else { Obj(s.holder) };
                    Some(self.heap.get(holder).slots[s.slot as usize].clone())
                }
                None => None,
            },
        };
        match known {
            Some(Value::Accessor(Some(g), _)) => return self.call(&Value::Obj(g.obj()), receiver.clone(), &[]),
            Some(Value::Accessor(None, _)) => return Ok(Value::Undefined),
            Some(v) => return Ok(self.keep(v)),
            None => {}
        }
        let mut at = Some(o);
        while let Some(o) = at {
            if let Kind::Proxy(..) = self.heap.kind(o) {
                return self.proxy_get(o, key, receiver);
            }
            if let Kind::Host(..) = self.heap.kind(o) {
                self.receiver = receiver.clone();
            }
            if let Some(s) = self.get_own(o, key)? {
                return match s.value {
                    Value::Accessor(Some(g), _) => self.call(&Value::Obj(g.obj()), receiver.clone(), &[]),
                    Value::Accessor(None, _) => Ok(Value::Undefined),
                    v => Ok(self.keep(v)),
                };
            }
            if let (Kind::Typed(_), Some(_)) = (self.heap.kind(o), self.typed_key(key)) {
                return Ok(Value::Undefined);
            }
            at = self.heap.proto(o);
        }
        Ok(Value::Undefined)
    }

    /// Of any value; numbers, strings and so on have properties as well.
    pub fn get_v(&mut self, v: &Value, key: Key) -> Res {
        let proto = match v {
            Value::Obj(o) => return self.get(*o, key),
            Value::Str(s) => {
                if key == k::LENGTH {
                    return Ok(Value::from(s.len()));
                }
                if let Some(i) = key.as_index()
                    && (i as usize) < s.len()
                {
                    return Ok(Value::Str(s.slice(i as usize, i as usize + 1)));
                }
                Proto::String
            }
            v if v.is_all() => {
                let o = self.all_object();
                return self.get(o, key);
            }
            Value::Num(_) => Proto::Number,
            Value::Bool(_) => Proto::Boolean,
            Value::Sym(_) => Proto::Symbol,
            Value::BigInt(_) => Proto::BigInt,
            v => {
                let (what, name) = (self.display(v), self.heap.atoms.text(key).to_text());
                return Err(self.type_error(&format!("Cannot read properties of {what} (reading '{name}')")));
            }
        };
        let p = self.proto(proto);
        self.get_with(p, key, v)
    }

    pub fn get_index(&mut self, o: Obj, i: usize) -> Res {
        if let Some(v) = self.host_item(o, i as f64) {
            return Ok(self.keep(v));
        }
        if let Kind::Array(items) = self.heap.kind(o)
            && let Some(v) = items.get(i).filter(|v| !v.is_empty())
        {
            let v = v.clone();
            return Ok(self.keep(v));
        }
        let key = self.index_key(i);
        self.get(o, key)
    }

    /// `o[i]` where `o` is a list of the embedding program that has it.
    pub(crate) fn host_item(&mut self, o: Obj, i: f64) -> Option<Value> {
        let Kind::Host(HostClass { list: Some(l), .. }, _) = self.heap.kind(o) else { return None };
        let (item, at) = (l.item, i as u32);
        if f64::from(at) == i { item(self, o, at) } else { None }
    }

    pub fn index_key(&mut self, i: usize) -> Key {
        match u32::try_from(i).ok().and_then(Key::index) {
            Some(key) => key,
            None => self.heap.key(&crate::convert::number_to_string(i as f64)),
        }
    }

    pub fn has(&mut self, o: Obj, key: Key) -> Res<bool> {
        let mut at = Some(o);
        while let Some(o) = at {
            if let Kind::Proxy(..) = self.heap.kind(o) {
                return self.proxy_has(o, key);
            }
            if let Kind::Namespace(names) = self.heap.kind(o)
                && names.iter().any(|n| n.0 == key)
            {
                return Ok(true);
            }
            let has = match self.has_plainly(o, key) {
                Some(has) => has,
                None => self.get_own(o, key)?.is_some(),
            };
            if has {
                return Ok(true);
            }
            if matches!(self.heap.kind(o), Kind::Typed(_)) && self.typed_key(key).is_some() {
                return Ok(false);
            }
            at = self.heap.proto(o);
        }
        Ok(false)
    }

    // ---- Writing ----

    /// An assignment. Returns false if it was refused.
    pub fn set(&mut self, o: Obj, key: Key, v: Value) -> Res<bool> {
        self.set_with(o, key, v, &Value::Obj(o))
    }

    /// Like an assignment in strict code.
    pub fn put(&mut self, o: Obj, key: Key, v: Value) -> Res<()> {
        self.assign(&Value::Obj(o), key, v, true)
    }

    /// `o[key] = v` for an ordinary object, if nothing further up has a say in
    /// it. Otherwise nothing happens, and `v` comes back.
    pub(crate) fn assign_plainly(&mut self, o: Obj, key: Key, v: Value) -> Result<(), Value> {
        let object = self.heap.get(o);
        let shape = object.shape;
        if !matches!(object.kind, Kind::Ordinary) || object.lazy || shape == NO_SHAPE || key.as_index().is_some() {
            return Err(v);
        }
        if let Some((slot, flags)) = self.heap.slot_in_shape(shape, key) {
            if !flags.has(Flags::WRITABLE) || matches!(object.slots[slot], Value::Accessor(..)) {
                return Err(v);
            }
            self.heap.get_mut(o).slots[slot] = v;
            return Ok(());
        }
        // Prototypes get their methods like this. To look for them in the
        // caches would mean that these have to be emptied.
        if !object.extensible || self.heap.is_unique(shape) {
            return Err(v);
        }
        let site = self.known_site(o, key).or_else(|| self.find_place(o, key));
        if site.is_none_or(|s| s.slot != MISSING) {
            return Err(v);
        }
        self.heap.put(o, key, v, Flags::ALL);
        Ok(())
    }

    /// Whether an object has a property itself, where only looking tells.
    pub(crate) fn has_plainly(&self, o: Obj, key: Key) -> Option<bool> {
        if !self.is_regular(o, key) {
            return None;
        }
        let shape = self.heap.get(o).shape;
        Some(match shape {
            NO_SHAPE => self.heap.entry_of(o, key).is_some(),
            s => self.heap.slot_in_shape(s, key).is_some(),
        })
    }

    pub fn assign(&mut self, o: &Value, key: Key, mut v: Value, strict: bool) -> Res<()> {
        if let Value::Obj(x) = o {
            match self.assign_plainly(*x, key, v) {
                Ok(()) => return Ok(()),
                Err(same) => v = same,
            }
            // A setter of the class.
            let shape = self.heap.get(*x).shape;
            if shape != NO_SHAPE
                && !self.heap.is_unique(shape)
                && (self.known_site(*x, key).is_some() || self.find_place(*x, key).is_some())
                && let Some(Some(Value::Accessor(_, Some(f)))) = self.known_place(*x, key)
            {
                let f = Value::Obj(f.obj());
                return self.call(&f, o.clone(), &[v]).map(drop);
            }
        }
        let done = match o {
            Value::Obj(x) => self.set_with(*x, key, v, o)?,
            v if v.is_nullish() => {
                let (what, name) = (self.display(v), self.heap.atoms.text(key).to_text());
                return Err(self.type_error(&format!("Cannot set properties of {what} (setting '{name}')")));
            }
            _ => {
                let w = self.to_object(o)?;
                self.set_with(w, key, v, o)?
            }
        };
        if !done && strict {
            let name = self.heap.atoms.text(key).to_text();
            return Err(self.type_error(&format!("Cannot assign to read only property '{name}' of object")));
        }
        Ok(())
    }

    pub fn set_with(&mut self, o: Obj, key: Key, v: Value, receiver: &Value) -> Res<bool> {
        let mut at = Some(o);
        while let Some(holder) = at {
            match self.heap.kind(holder) {
                Kind::Proxy(..) => return self.proxy_set(holder, key, v, receiver),
                Kind::Host(HostClass { set: Some(set), .. }, _) if *receiver == holder => {
                    if set(self, holder, key, &v)? {
                        return Ok(true);
                    }
                }
                Kind::Typed(_) => match self.typed_key(key) {
                    Some(i) if *receiver == holder => {
                        self.typed_set(holder, i.unwrap_or(usize::MAX), &v)?;
                        return Ok(true);
                    }
                    Some(i) if i.is_none_or(|i| self.view(holder).is_none_or(|v| i >= v.len)) => return Ok(true),
                    _ => {}
                },
                _ => {}
            }
            // An element or a plain property of the object itself.
            if let Some(s) = self.get_own(holder, key)? {
                match s.value {
                    Value::Accessor(_, Some(f)) => {
                        self.call(&Value::Obj(f.obj()), receiver.clone(), &[v])?;
                        return Ok(true);
                    }
                    Value::Accessor(..) => return Ok(false),
                    _ if !s.flags.has(Flags::WRITABLE) => return Ok(false),
                    _ if *receiver == holder => return self.store_own(holder, key, v),
                    _ => break,
                }
            }
            at = self.heap.proto(holder);
        }
        let Value::Obj(r) = receiver else { return Ok(false) };
        if *r != o || matches!(self.heap.kind(*r), Kind::Proxy(..)) {
            // Somebody else gets the property: `super.x = …` or `Reflect.set`.
            if let Some(s) = self.get_own(*r, key)? {
                if matches!(s.value, Value::Accessor(..)) || !s.flags.has(Flags::WRITABLE) {
                    return Ok(false);
                }
                return self.define(*r, key, &Descriptor { value: Some(v), ..Default::default() });
            }
            return self.define(*r, key, &Descriptor::data(v, Flags::ALL));
        }
        self.add_own(*r, key, v, Flags::ALL)
    }

    /// Changes an existing, writable property.
    fn store_own(&mut self, o: Obj, key: Key, v: Value) -> Res<bool> {
        if let Some(c) = self.mapped_cell(o, key) {
            self.heap.set_cell(c, v);
            return Ok(true);
        }
        match (self.heap.kind_mut(o), key.as_index()) {
            (Kind::Array(items) | Kind::Arguments(items), Some(i)) if (i as usize) < items.len() => {
                items[i as usize] = v;
                return Ok(true);
            }
            (Kind::Array(_), None) if key == k::LENGTH => {
                return self.define_length(o, &Descriptor { value: Some(v), ..Default::default() });
            }
            (Kind::Namespace(_), _) => return Ok(false),
            _ => {}
        }
        self.heap.store(o, key, v);
        Ok(true)
    }

    /// Creates a property that does not exist yet.
    fn add_own(&mut self, o: Obj, key: Key, v: Value, flags: Flags) -> Res<bool> {
        if !self.heap.get(o).extensible {
            return Ok(false);
        }
        if key.as_index().is_some()
            && (o == self.proto(crate::realm::Proto::Array) || o == self.proto(crate::realm::Proto::Object))
        {
            self.indexed_protos = true;
        }
        if matches!(self.heap.kind(o), Kind::Array(_))
            && self.length_is_fixed(o)
            && self.list_index(key).is_some_and(|i| self.length(o).is_ok_and(|n| i >= n))
        {
            return Ok(false);
        }
        let fixed = self.length_is_fixed(o);
        if let (Kind::Array(items) | Kind::Arguments(items), Some(i)) = (self.heap.kind_mut(o), key.as_index()) {
            let i = i as usize;
            if flags == Flags::ALL && i < items.len() + MAX_GAP {
                self.heap.debt += size_of::<Value>();
                let (Kind::Array(items) | Kind::Arguments(items)) = self.heap.kind_mut(o) else { return Ok(true) };
                if i >= items.len() {
                    items.resize(i, Value::Empty);
                    items.push(v);
                } else {
                    items[i] = v;
                }
                return Ok(true);
            }
            let length = items.len().max(i + 1).max(self.sparse_length(o));
            self.set_sparse(o, length, fixed);
        }
        self.heap.put(o, key, v, flags);
        if matches!(self.heap.kind(o), Kind::Array(_)) && key.as_index().is_none() && !self.is_symbol(key) {
            // The highest indices of all are kept like names.
            let n = self.heap.atoms.text(key).to_text().parse::<u32>().unwrap_or(0) as usize;
            if n >= 1 << 31 && n < u32::MAX as usize && n >= self.length(o)? {
                self.set_sparse(o, n + 1, false);
            }
        }
        Ok(true)
    }

    pub fn length(&mut self, o: Obj) -> Res<usize> {
        if let Kind::Array(items) = self.heap.kind(o) {
            return Ok(items.len().max(self.sparse_length(o)));
        }
        let v = self.get(o, k::LENGTH)?;
        self.to_length(&v)
    }

    /// Whether `length` cannot be changed any more.
    fn length_is_fixed(&self, o: Obj) -> bool {
        let object = self.heap.get(o);
        object.frozen
            || object.shape == NO_SHAPE && self.heap.find(o, k::SPARSE).is_some_and(|s| s.flags.has(Flags::ENUMERABLE))
    }

    fn set_sparse(&mut self, o: Obj, n: usize, fixed: bool) {
        self.heap.make_dictionary(o);
        let flags = Flags::NONE.set(Flags::ENUMERABLE, fixed);
        self.heap.put(o, k::SPARSE, Value::from(n), flags);
    }

    /// The place in a list that a key means. High ones are kept like names.
    fn list_index(&self, key: Key) -> Option<usize> {
        if let Some(i) = key.as_index() {
            return Some(i as usize);
        }
        if (key.number() as usize) < crate::realm::NAMES.len() || self.is_symbol(key) {
            return None;
        }
        let text = self.heap.atoms.text(key);
        if text.len() != 10 || !(49..58).contains(&text.unit(0)) {
            return None;
        }
        text.to_text().parse::<u32>().ok().filter(|n| *n < u32::MAX).map(|n| n as usize)
    }

    /// `ArraySetLength` of the standard.
    fn define_length(&mut self, o: Obj, d: &Descriptor) -> Res<bool> {
        let odd = d.configurable == Some(true) || d.enumerable == Some(true) || d.is_accessor();
        let Some(v) = &d.value else {
            let fixed = self.length_is_fixed(o);
            if odd || fixed && d.writable == Some(true) {
                return Ok(false);
            }
            if d.writable == Some(false) && !fixed {
                let n = self.length(o)?;
                self.set_sparse(o, n, true);
            }
            return Ok(true);
        };
        // The standard asks twice.
        let n = f64::from(crate::convert::to_int32(self.to_number(v)?) as u32);
        if n != self.to_number(v)? {
            return Err(self.range_error("Invalid array length"));
        }
        let (n, had, fixed) = (n as usize, self.length(o)?, self.length_is_fixed(o));
        if odd || fixed && (d.writable == Some(true) || n != had) {
            return Ok(false);
        }
        let done = n == had || self.set_length(o, n);
        if d.writable == Some(false) && !fixed {
            let n = self.length(o)?;
            self.set_sparse(o, n, true);
        }
        Ok(done)
    }

    /// Returns false if an element cannot go away. It stays then, with all
    /// before it.
    fn set_length(&mut self, o: Obj, mut n: usize) -> bool {
        let sealed = self.heap.get(o).sealed;
        let sparse = self.sparse_length(o) > 0;
        let wanted = n;
        if sparse {
            for (key, flags) in self.heap.keys(o) {
                if !flags.has(Flags::CONFIGURABLE) || sealed {
                    n = self.list_index(key).map_or(n, |i| n.max(i + 1));
                }
            }
        }
        let Kind::Array(items) = self.heap.kind_mut(o) else { return true };
        if sealed && let Some(last) = items.iter().rposition(|v| !v.is_empty()) {
            n = n.max(last + 1);
        }
        let have = items.len();
        items.truncate(n);
        if n > have && n < have + MAX_GAP && !sparse {
            items.resize(n, Value::Empty);
            self.heap.debt += n * size_of::<Value>();
            return true;
        }
        if sparse {
            for (key, _) in self.heap.keys(o) {
                if self.list_index(key).is_some_and(|i| i >= n) {
                    self.heap.remove(o, key);
                }
            }
        }
        if n <= have {
            if sparse {
                self.heap.remove(o, k::SPARSE);
            }
        } else {
            self.set_sparse(o, n, false);
        }
        n == wanted
    }

    /// `Object.defineProperty`. Returns false if it was refused.
    pub fn define(&mut self, o: Obj, key: Key, d: &Descriptor) -> Res<bool> {
        if let Kind::Proxy(..) = self.heap.kind(o) {
            return self.proxy_define(o, key, d);
        }
        if let (Kind::Typed(_), Some(i)) = (self.heap.kind(o), self.typed_key(key)) {
            let Some(i) = i.filter(|i| self.view(o).is_some_and(|v| *i < v.len)) else { return Ok(false) };
            let refused = [d.configurable, d.enumerable, d.writable].contains(&Some(false));
            if refused || d.is_accessor() {
                return Ok(false);
            }
            if let Some(v) = &d.value {
                self.typed_set(o, i, v)?;
            }
            return Ok(true);
        }
        if key == k::LENGTH && matches!(self.heap.kind(o), Kind::Array(_)) {
            return self.define_length(o, d);
        }
        let old = self.get_own(o, key)?;
        let Some(old) = old else {
            if !self.heap.get(o).extensible {
                return Ok(false);
            }
            let flags = Flags::NONE
                .set(Flags::WRITABLE, d.writable == Some(true))
                .set(Flags::ENUMERABLE, d.enumerable == Some(true))
                .set(Flags::CONFIGURABLE, d.configurable == Some(true));
            let v = if d.is_accessor() {
                Value::accessor(d.get.flatten(), d.set.flatten())
            } else {
                d.value.clone().unwrap_or_default()
            };
            return self.add_own(o, key, v, flags);
        };
        let was_accessor = matches!(old.value, Value::Accessor(..));
        if matches!(self.heap.kind(o), Kind::Namespace(_)) && !self.is_symbol(key) {
            // Nothing can be changed; only what is so already may be asked for.
            return Ok(d.configurable != Some(true)
                && d.enumerable != Some(false)
                && d.writable != Some(false)
                && !d.is_accessor()
                && d.value.as_ref().is_none_or(|v| v.same_value(&old.value)));
        }
        if !old.flags.has(Flags::CONFIGURABLE) {
            if !d.fits(true, Some(&old)) {
                return Ok(false);
            }
            if was_accessor || !old.flags.has(Flags::WRITABLE) {
                return Ok(true);
            }
        }
        let mut flags = old.flags;
        for (v, f) in [(d.enumerable, Flags::ENUMERABLE), (d.configurable, Flags::CONFIGURABLE)] {
            flags = v.map_or(flags, |v| flags.set(f, v));
        }
        let value = if d.is_accessor() {
            flags = flags.set(Flags::WRITABLE, false);
            let (g, s) = if let Value::Accessor(g, s) = old.value { (g, s) } else { (None, None) };
            Value::Accessor(d.get.map_or(g, |f| f.map(Fun::from)), d.set.map_or(s, |f| f.map(Fun::from)))
        } else if d.value.is_some() || d.writable.is_some() {
            flags = match d.writable {
                Some(w) => flags.set(Flags::WRITABLE, w),
                None if was_accessor => flags.set(Flags::WRITABLE, false),
                None => flags,
            };
            d.value.clone().unwrap_or(if was_accessor { Value::Undefined } else { old.value })
        } else {
            old.value
        };
        let mut value = value;
        if let Some(c) = self.mapped_cell(o, key).filter(|_| !matches!(value, Value::Accessor(..))) {
            if d.value.is_some() {
                self.heap.set_cell(c, value.clone());
            }
            if flags.has(Flags::WRITABLE) {
                value = Value::Cell(c);
            }
        }
        match (self.heap.kind(o), key.as_index()) {
            (Kind::Array(items) | Kind::Arguments(items), Some(i)) if (i as usize) < items.len() => {
                if flags != self.element_flags(o) {
                    // One special element: it becomes an ordinary property.
                    return self.define_odd_element(o, i as usize, value, flags);
                }
                if let Kind::Array(items) | Kind::Arguments(items) = self.heap.kind_mut(o) {
                    items[i as usize] = value;
                }
                return Ok(true);
            }
            _ => {}
        }
        self.heap.put(o, key, value, flags);
        Ok(true)
    }

    /// Moves the elements from `i` on out of the list, so that they can have
    /// flags or getters.
    fn define_odd_element(&mut self, o: Obj, i: usize, value: Value, flags: Flags) -> Res<bool> {
        let length = self.length(o)?;
        let normal = self.element_flags(o);
        let fixed = self.length_is_fixed(o);
        let (Kind::Array(items) | Kind::Arguments(items)) = self.heap.kind_mut(o) else { return Ok(true) };
        let moved = items.split_off(i);
        self.heap.make_dictionary(o);
        for (n, v) in moved.into_iter().enumerate() {
            let Some(key) = Key::index((i + n) as u32) else { continue };
            match n {
                0 => self.heap.put(o, key, value.clone(), flags),
                _ if v.is_empty() => {}
                _ => self.heap.put(o, key, v, normal),
            }
        }
        self.set_sparse(o, length, fixed);
        Ok(true)
    }

    /// Makes the attributes and operations of an interface look as they have to:
    /// those of its prototype, and those of itself, can be listed.
    pub fn list_members(&mut self, class: Obj) {
        let fixed = [k::PROTOTYPE, k::LENGTH, k::NAME];
        let is_name = |heap: &Heap, key: Key| heap.atoms.kind(key) != AtomKind::Symbol;
        self.heap.list_members(class, |h, key| is_name(h, key) && !fixed.contains(&key));
        if let Some(p) = self.heap.find(class, k::PROTOTYPE).and_then(|s| s.value.as_obj()) {
            self.heap.list_members(p, |h, key| is_name(h, key) && key != k::CONSTRUCTOR);
        }
    }

    /// Sets how many arguments a function has to get.
    pub fn set_arity(&mut self, f: Obj, n: u32) {
        self.materialize(f);
        self.heap.put(f, k::LENGTH, Value::Num(f64::from(n)), Flags::CONFIGURABLE);
    }

    pub fn set_name(&mut self, f: Obj, name: Value) {
        self.heap.put(f, k::NAME, name, Flags::CONFIGURABLE);
    }

    /// Creates a property without asking anybody.
    pub fn define_hidden(&mut self, o: Obj, key: Key, v: Value) {
        self.heap.put(o, key, v, Flags::HIDDEN);
    }

    pub fn delete(&mut self, o: Obj, key: Key) -> Res<bool> {
        let hook = match self.heap.kind(o) {
            Kind::Proxy(..) => return self.proxy_delete(o, key),
            Kind::Namespace(names) if names.iter().any(|n| n.0 == key) => return Ok(false),
            Kind::Host(c, _) => c.delete,
            _ => None,
        };
        if let Some(delete) = hook
            && delete(self, o, key)?
        {
            return Ok(true);
        }
        let Some(s) = self.get_own(o, key)? else { return Ok(true) };
        let is_element = matches!(self.heap.kind(o), Kind::Typed(_)) && self.typed_key(key).is_some();
        if is_element || !s.flags.has(Flags::CONFIGURABLE) {
            return Ok(false);
        }
        if let (Kind::Array(items) | Kind::Arguments(items), Some(i)) = (self.heap.kind_mut(o), key.as_index())
            && let Some(v) = items.get_mut(i as usize).filter(|v| !v.is_empty())
        {
            *v = Value::Empty;
            return Ok(true);
        }
        self.heap.remove(o, key);
        Ok(true)
    }

    /// All own names and symbols, in the order of the standard.
    pub fn own_keys(&mut self, o: Obj) -> Res<Vec<Key>> {
        if self.heap.get(o).lazy {
            self.materialize(o);
        }
        let mut out: Vec<Key> = Vec::new();
        let indices = |n: usize| (0..n as u32).filter_map(Key::index);
        match self.heap.kind(o) {
            Kind::Array(items) | Kind::Arguments(items) => {
                out.extend(indices(items.len()).zip(items).filter(|(_, v)| !v.is_empty()).map(|(k, _)| k));
            }
            Kind::Primitive(Value::Str(s)) => out.extend(indices(s.len())),
            Kind::Typed(_) => out.extend(indices(self.view(o).map_or(0, |v| v.len))),
            Kind::Namespace(n) => out.extend(n.iter().map(|n| n.0)),
            Kind::Proxy(..) => return self.proxy_own_keys(o),
            Kind::Host(HostClass { keys: Some(keys), .. }, _) => out.extend(keys(self, o)),
            _ => {}
        }
        let is_array = matches!(self.heap.kind(o), Kind::Array(_));
        let has_length = is_array || matches!(self.heap.kind(o), Kind::Primitive(Value::Str(_)));
        let named = self.heap.keys(o);
        out.extend(named.iter().filter(|(k, _)| k.as_index().is_some()).map(|e| e.0));
        if has_length {
            out.push(k::LENGTH);
        }
        let rest =
            named.iter().filter(|(key, _)| key.as_index().is_none() && *key != k::SPARSE && !self.is_shared(*key));
        out.extend(rest.map(|e| e.0));
        if matches!(self.heap.kind(o), Kind::Function(_)) {
            // These are made late, but were always there.
            out.sort_by_key(|key| match *key {
                _ if key.as_index().is_some() => 0,
                k::LENGTH => 1,
                k::NAME => 2,
                k::PROTOTYPE => 3,
                _ => 4,
            });
        }
        Ok(out)
    }

    /// Symbols of the embedding program are its own business.
    fn is_shared(&self, key: Key) -> bool {
        self.is_symbol(key) && self.common.values().any(|k| *k == key)
    }

    pub fn is_symbol(&self, key: Key) -> bool {
        self.heap.atoms.kind(key) == AtomKind::Symbol
    }

    /// Names, without symbols, of properties that loops see.
    pub fn enumerable_names(&mut self, o: Obj) -> Res<Vec<Key>> {
        let mut out = Vec::new();
        for key in self.own_keys(o)? {
            if !self.is_symbol(key) && self.get_own(o, key)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE)) {
                out.push(key);
            }
        }
        Ok(out)
    }

    /// `{...source}`
    pub fn copy_props(&mut self, to: Obj, source: &Value, skip: &[Key]) -> Res<()> {
        if source.is_nullish() {
            return Ok(());
        }
        let from = self.to_object(source)?;
        if skip.is_empty() && self.heap.copy_all(from, to) {
            return Ok(());
        }
        if from != to
            && matches!(self.heap.kind(to), Kind::Ordinary)
            && let Some(names) = self.heap.plain_names(from)
        {
            for (i, key) in names.into_iter().enumerate().filter(|k| !skip.contains(&k.1)) {
                let v = self.heap.get(from).slots[i].clone();
                self.heap.put(to, key, v, Flags::ALL);
            }
            return Ok(());
        }
        for key in self.own_keys(from)? {
            if skip.contains(&key) {
                continue;
            }
            if self.get_own(from, key)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE)) {
                let v = self.get(from, key)?;
                self.define(to, key, &Descriptor::data(v, Flags::ALL))?;
            }
        }
        Ok(())
    }

    /// The elements of a list the compiler made.
    pub fn array_items(&self, v: &Value) -> Vec<Value> {
        match v {
            Value::Obj(o) => match self.heap.kind(*o) {
                Kind::Array(items) => items.iter().map(|v| v.clone().or_undefined()).collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Elements of anything like an array.
    pub fn list(&mut self, v: &Value) -> Res<Vec<Value>> {
        let Value::Obj(o) = v else { return Err(self.type_error("CreateListFromArrayLike called on non-object")) };
        if let Kind::Array(_) = self.heap.kind(*o) {
            return Ok(self.array_items(v));
        }
        let n = self.length(*o)?;
        if n > 1 << 24 {
            return Err(self.range_error("Invalid array length"));
        }
        (0..n).map(|i| self.get_index(*o, i)).collect()
    }

    pub fn new_arguments(&mut self, args: Vec<Value>, function: Obj, strict: bool) -> Value {
        let n = args.len();
        let values = self.proto(Proto::Array);
        let steps = self.heap.find(values, k::ITERATOR);
        let (generation, shape) = self.argument_shapes[usize::from(strict)];
        if let (true, Some(s)) = (generation == self.heap.generation && shape != NO_SHAPE, &steps) {
            let o = self.heap.alloc_shaped(shape, Kind::Arguments(args));
            let slots = &mut self.heap.get_mut(o).slots;
            slots.reserve_exact(3);
            slots.push(Value::from(n));
            slots.push(if strict { Value::accessor(self.refuses, self.refuses) } else { Value::Obj(function) });
            slots.push(s.value.clone());
            return Value::Obj(o);
        }
        let proto = self.proto(Proto::Object);
        let o = self.heap.alloc(Some(proto), Kind::Arguments(args));
        self.heap.put(o, k::LENGTH, Value::from(n), Flags::HIDDEN);
        if strict {
            self.heap.put(o, k::CALLEE, Value::accessor(self.refuses, self.refuses), Flags::NONE);
        } else {
            self.heap.put(o, k::CALLEE, Value::Obj(function), Flags::HIDDEN);
        }
        if let Some(s) = steps {
            self.heap.put(o, k::ITERATOR, s.value, Flags::HIDDEN);
            self.argument_shapes[usize::from(strict)] = (self.heap.generation, self.heap.get(o).shape);
        }
        Value::Obj(o)
    }

    // ---- Remembered places ----

    /// What a key means for typed arrays: `None` is an ordinary property, and
    /// `Some(None)` a number that is no place, such as `-1` or `NaN`.
    pub(crate) fn typed_key(&self, key: Key) -> Option<Option<usize>> {
        if let Some(i) = key.as_index() {
            return Some(Some(i as usize));
        }
        // The names that the engine uses itself.
        if (key.number() as usize) < crate::realm::NAMES.len() || self.is_symbol(key) {
            return None;
        }
        let text = self.heap.atoms.text(key);
        let first = text.unit(0);
        if text.is_empty() || !(48..58).contains(&first) && ![45, 73, 78].contains(&first) {
            return None;
        }
        let text = text.to_text();
        if text == "-0" {
            return Some(None);
        }
        let n = crate::convert::string_to_number(&Str::new(&text));
        (crate::convert::number_to_string(n) == text)
            .then(|| ((0.0..1e15).contains(&n) && n.fract() == 0.0).then_some(n as usize))
    }

    /// Whether other objects of the same shape behave the same.
    fn is_regular(&self, o: Obj, key: Key) -> bool {
        match self.heap.kind(o) {
            Kind::Proxy(..) | Kind::Namespace(_) => false,
            Kind::Primitive(Value::Str(_)) => key != k::LENGTH && key.as_index().is_none(),
            Kind::Host(c, _) => c.get.is_none() && c.set.is_none(),
            Kind::Array(_) | Kind::Arguments(_) => key != k::LENGTH && key.as_index().is_none(),
            Kind::Typed(_) => self.typed_key(key).is_none(),
            Kind::Function(_) => !matches!(key, k::LENGTH | k::NAME | k::PROTOTYPE) || !self.heap.get(o).lazy,
            _ => !self.heap.get(o).lazy,
        }
    }

    #[inline]
    /// What is known about a property of all objects of some shape: `Some` of
    /// nothing if they do not have it.
    pub(crate) fn known_place(&self, o: Obj, key: Key) -> Option<Option<&Value>> {
        let site = self.known_site(o, key)?;
        let holder = if site.holder == u32::MAX { o } else { Obj(site.holder) };
        Some(if site.slot == MISSING { None } else { Some(&self.heap.get(holder).slots[site.slot as usize]) })
    }

    /// The value of a property, or nothing if there is no such property.
    /// `None` if there is more to it than looking, as with accessors.
    pub(crate) fn plain_value(&mut self, o: Obj, key: Key) -> Option<Option<Value>> {
        if self.known_site(o, key).is_none() {
            self.find_place(o, key)?;
        }
        match self.known_place(o, key)? {
            Some(Value::Accessor(..)) => None,
            v => Some(v.cloned()),
        }
    }

    /// Where the value of a property is, which may be an accessor. Null if
    /// there is more to it than looking.
    #[inline]
    pub(crate) fn look(&mut self, o: Obj, key: Key) -> *const Value {
        const NOTHING: &Value = &Value::Undefined;
        let mut at = o;
        loop {
            if self.heap.get(at).shape != NO_SHAPE {
                let site = match self.known_site(at, key) {
                    Some(s) => s,
                    None => match self.find_place(at, key) {
                        Some(s) => s,
                        None => return std::ptr::null(),
                    },
                };
                return self.value_at(at, site);
            }
            if !self.is_regular(at, key) {
                return std::ptr::null();
            }
            if let Some(i) = self.heap.entry_of(at, key) {
                return self.heap.entry_at(at, key, i);
            }
            match self.heap.proto(at) {
                Some(p) => at = p,
                None => return NOTHING,
            }
        }
    }

    /// The value that a site of `o` is about.
    #[inline]
    fn value_at(&self, o: Obj, site: Site) -> *const Value {
        const NOTHING: &Value = &Value::Undefined;
        if site.slot == MISSING {
            return NOTHING;
        }
        let holder = if site.holder == u32::MAX { o } else { Obj(site.holder) };
        &self.heap.get(holder).slots[site.slot as usize]
    }

    /// The same for a place in the source, which remembers it.
    #[inline]
    pub(crate) fn look_for(&mut self, linked: &Linked, i: u32, o: Obj) -> *const Value {
        let place = &linked.places[i as usize];
        if self.heap.get(o).shape == NO_SHAPE {
            self.remember(linked, i, o, place.key);
            return self.look(o, place.key);
        }
        let site = match self.known_site(o, place.key) {
            Some(s) => s,
            None => match self.find_place(o, place.key) {
                Some(s) => s,
                None => return std::ptr::null(),
            },
        };
        place.site.set(site);
        self.value_at(o, site)
    }

    #[inline]
    fn known_site(&self, o: Obj, key: Key) -> Option<Site> {
        let shape = self.heap.get(o).shape;
        let p = &self.places[place(shape, key)];
        if p.site.shape != shape || p.key != key || p.generation != self.heap.generation || !self.is_regular(o, key) {
            return None;
        }
        (p.site.holder == u32::MAX || p.site.epoch == self.heap.epoch).then_some(p.site)
    }

    /// Looks for a property, and remembers for all objects of this shape
    /// where it is.
    fn find_place(&mut self, o: Obj, key: Key) -> Option<Site> {
        let site = self.search_place(o, key)?;
        if site.holder != u32::MAX {
            self.heap.seek(key);
        }
        self.places[place(site.shape, key)] = Place { key, generation: self.heap.generation, site };
        Some(site)
    }

    fn search_place(&self, o: Obj, key: Key) -> Option<Site> {
        let object = self.heap.get(o);
        let shape = object.shape;
        if shape == NO_SHAPE || !self.is_regular(o, key) || object.lazy && key == k::PROTOTYPE {
            return None;
        }
        // Real lists have the same shape as objects that only inherit from
        // their prototype.
        if key == k::LENGTH && self.heap.proto(o) == Some(self.protos[crate::realm::Proto::Array as usize]) {
            return None;
        }
        let mut site = Site { shape, epoch: self.heap.epoch, holder: u32::MAX, slot: 0 };
        let mut at = o;
        loop {
            let s = self.heap.get(at).shape;
            if s == NO_SHAPE || !self.is_regular(at, key) || at != o && self.heap.get(at).lazy {
                return None;
            }
            if let Some((slot, _)) = self.heap.slot_in_shape(s, key) {
                site.slot = slot as u32;
                return Some(site);
            }
            match self.heap.proto(at) {
                Some(p) => (at, site.holder) = (p, p.0),
                None => {
                    // No object is its own prototype, so this is odd enough
                    // to make sure that the epoch counts.
                    site.holder = if site.holder == u32::MAX { u32::MAX - 1 } else { site.holder };
                    site.slot = MISSING;
                    return Some(site);
                }
            }
        }
    }

    /// Where the value is that a place in the source is about, if that is
    /// known and it can simply be copied. Null otherwise.
    #[inline(always)]
    pub(crate) fn cached_at(&self, linked: &Linked, i: u32, v: &Value) -> *const Value {
        let Value::Obj(o) = v else { return std::ptr::null() };
        let object = self.heap.get(*o);
        let site = linked.places[i as usize].site.get();
        if object.shape != site.shape {
            if site.shape == DICTIONARY && site.holder == o.0 {
                return self.heap.entry_at(*o, linked.places[i as usize].key, site.slot);
            }
            return std::ptr::null();
        }
        let holder = if site.holder == u32::MAX {
            object
        } else if site.epoch != self.heap.epoch || site.slot == MISSING {
            return std::ptr::null();
        } else {
            self.heap.get(Obj(site.holder))
        };
        match &holder.slots[site.slot as usize] {
            Value::Accessor(..) => std::ptr::null(),
            v => v,
        }
    }

    /// The function that gives the value, if that is known.
    #[inline]
    pub(crate) fn getter_at(&self, linked: &Linked, i: u32, v: &Value) -> Option<Obj> {
        let Value::Obj(o) = v else { return None };
        let object = self.heap.get(*o);
        let site = linked.places[i as usize].site.get();
        if object.shape != site.shape {
            return None;
        }
        let holder = if site.holder == u32::MAX {
            object
        } else if site.epoch != self.heap.epoch || site.slot == MISSING {
            return None;
        } else {
            self.heap.get(Obj(site.holder))
        };
        if let Value::Accessor(g, _) = &holder.slots[site.slot as usize] { g.map(Fun::obj) } else { None }
    }

    /// The same for a global variable.
    #[inline(always)]
    pub(crate) fn global_at(&self, linked: &Linked, i: u32) -> *const Value {
        let site = linked.places[i as usize].site.get();
        if site.shape != LEXICAL {
            return self.cached_at(linked, i, &Value::Obj(self.global));
        }
        let v = self.heap.cell(crate::value::CellId(site.holder));
        if v.is_empty() { std::ptr::null() } else { v }
    }

    /// The value of a property if it is quickly found and no function stands
    /// behind it, otherwise null.
    pub(crate) fn place_of(&self, o: Obj, key: Key) -> *const Value {
        const NOTHING: &Value = &Value::Undefined;
        match self.known_place(o, key) {
            Some(Some(Value::Accessor(..))) => std::ptr::null(),
            Some(Some(v)) => v,
            Some(None) => NOTHING,
            None if self.is_regular(o, key) => {
                self.heap.entry_of(o, key).map_or(std::ptr::null(), |i| self.heap.entry_at(o, key, i))
            }
            None => std::ptr::null(),
        }
    }

    /// The same for `o[key]` with a symbol or a text.
    fn quick_name(&mut self, linked: &Linked, pc: usize) -> Res<bool> {
        let [.., Value::Obj(o), key @ (Value::Sym(_) | Value::Str(_))] = &self.stack[..] else { return Ok(false) };
        let (o, key) = (*o, key.clone());
        let key = self.to_key(&key)?;
        // SAFETY: if it is somewhere, it is in the heap, and nothing has
        // happened since.
        let v = match unsafe { self.look(o, key).as_ref() } {
            None | Some(Value::Accessor(..)) => return Ok(false),
            Some(v) => v.clone(),
        };
        linked.heat.note(pc, crate::jit::seen::of(&v));
        self.stack.truncate(self.stack.len() - 2);
        self.set_pc(pc + 1);
        self.stack.push(v);
        Ok(true)
    }

    /// Reads a property of an object for machine code, if somebody has done
    /// that before for one of the same kind. Many places see many kinds.
    pub(crate) fn quick_miss(&mut self, linked: &Linked, pc: usize) -> Res<bool> {
        use crate::code::Op;
        if linked.code.ops[pc] == Op::GetIndex {
            if let [.., Value::Obj(o), Value::Num(i)] = &self.stack[..]
                && let Some(v) = self.host_item(*o, *i)
            {
                linked.heat.note(pc, crate::jit::seen::of(&v));
                self.stack.truncate(self.stack.len() - 2);
                self.set_pc(pc + 1);
                self.stack.push(v);
                return Ok(true);
            }
            return self.quick_name(linked, pc);
        }
        match linked.code.ops[pc] {
            Op::GetMethod(i) => {
                let Some(Value::Obj(o)) = self.stack.last() else { return Ok(false) };
                let from = self.look_for(linked, i, *o);
                // SAFETY: if it is somewhere, it is in the heap, and nothing
                // has happened since.
                let Some(f) = (unsafe { from.as_ref() }) else { return Ok(false) };
                if let Value::Accessor(..) = f {
                    return Ok(false);
                }
                let f = f.clone();
                linked.heat.note(pc, crate::jit::seen::of(&f));
                self.set_pc(pc + 1);
                let at = self.stack.len() - 1;
                self.stack.insert(at, f);
                return Ok(true);
            }
            Op::SetProp(i) => {
                let [.., Value::Obj(o), v] = &self.stack[..] else { return Ok(false) };
                let (o, v) = (*o, v.clone());
                if !self.set_named_plainly(linked, i, o, &v) {
                    return Ok(false);
                }
                self.stack.truncate(self.stack.len() - 2);
                self.set_pc(pc + 1);
                self.stack.push(v);
                return Ok(true);
            }
            _ => {}
        }
        let (o, i, taken) = match linked.code.ops[pc] {
            Op::GetProp(i) => (self.stack.last(), i, true),
            Op::GetLocalProp(a, i) => (self.stack.get(self.base() + a as usize), i.into(), false),
            Op::GetThisProp(i) => (self.stack.get(self.base() - 1), i, false),
            _ => return Ok(false),
        };
        let Some(Value::Obj(o)) = o else { return Ok(false) };
        let o = *o;
        let key = linked.places[i as usize].key;
        let from = self.look_for(linked, i, o);
        // SAFETY: if it is somewhere, it is in the heap, and nothing has
        // happened since.
        let v = {
            match unsafe { from.as_ref() } {
                Some(Value::Accessor(Some(g), _)) => {
                    let g = g.obj();
                    self.set_pc(pc + 1);
                    self.ask_function(g, o)?
                }
                None if key == k::LENGTH
                    && let Kind::Array(items) = self.heap.kind(o)
                    && self.heap.get(o).shape != NO_SHAPE =>
                {
                    Value::from(items.len())
                }
                None if key == k::LENGTH
                    && let Kind::Host(HostClass { list: Some(l), .. }, _) = self.heap.kind(o) =>
                {
                    let length = l.length;
                    Value::from(length(self, o))
                }
                Some(Value::Accessor(None, _)) | None => return Ok(false),
                Some(v) => v.clone(),
            }
        };
        linked.heat.note(pc, crate::jit::seen::of(&v));
        if taken {
            self.stack.pop();
        }
        self.set_pc(pc + 1);
        self.stack.push(v);
        Ok(true)
    }

    pub(crate) fn cached(&self, linked: &Linked, i: u32, v: &Value) -> Option<Value> {
        let o = match v {
            Value::Obj(o) => o,
            Value::Str(_) => &self.protos[crate::realm::Proto::String as usize],
            _ => return None,
        };
        let object = self.heap.get(*o);
        let site = linked.places[i as usize].site.get();
        if object.shape != site.shape {
            // The length of arrays is asked for all the time.
            if linked.places[i as usize].key == k::LENGTH
                && let Value::Str(s) = v
            {
                return Some(Value::from(s.len()));
            }
            if let Kind::Array(items) = &object.kind
                && linked.places[i as usize].key == k::LENGTH
                && object.shape != NO_SHAPE
            {
                return Some(Value::from(items.len()));
            }
            return None;
        }
        let holder = if site.holder == u32::MAX {
            object
        } else if site.epoch != self.heap.epoch {
            return None;
        } else if site.slot == MISSING {
            return Some(Value::Undefined);
        } else {
            self.heap.get(Obj(site.holder))
        };
        match &holder.slots[site.slot as usize] {
            Value::Accessor(..) => None,
            v => Some(v.clone()),
        }
    }

    /// Methods of texts are found in their prototype, which is itself a text
    /// and therefore odd, but not for ordinary names.
    fn remember_text(&mut self, linked: &Linked, i: u32, key: Key) {
        let o = self.protos[crate::realm::Proto::String as usize];
        let object = self.heap.get(o);
        if object.shape == NO_SHAPE || object.lazy {
            return;
        }
        if let Some((slot, _)) = self.heap.slot_in_shape(object.shape, key) {
            let (shape, epoch) = (object.shape, self.heap.epoch);
            linked.places[i as usize].site.set(Site { shape, epoch, holder: u32::MAX, slot: slot as u32 });
        }
    }

    pub(crate) fn get_named(&mut self, linked: &Linked, i: u32, v: &Value) -> Res {
        let key = linked.places[i as usize].key;
        if let Value::Obj(o) = v {
            if let Some(site) = self.remember(linked, i, *o, key) {
                // Most often that was all there is to do.
                let holder = if site.holder == u32::MAX { *o } else { Obj(site.holder) };
                let v = &self.heap.get(holder).slots[site.slot as usize];
                if !matches!(v, Value::Accessor(..)) {
                    let v = v.clone();
                    return Ok(self.keep(v));
                }
            }
        } else if let (Value::Str(_), false, None) = (v, key == k::LENGTH, key.as_index()) {
            self.remember_text(linked, i, key);
        }
        self.scoped(std::slice::from_ref(v), |vm| vm.get_v(v, key))
    }

    /// Notes where a property is found, if that holds for the whole shape.
    /// Returns the place if there is one.
    fn remember(&mut self, linked: &Linked, i: u32, o: Obj, key: Key) -> Option<Site> {
        if self.heap.get(o).shape == NO_SHAPE {
            if self.is_regular(o, key)
                && let Some(slot) = self.heap.entry_of(o, key)
            {
                linked.places[i as usize].site.set(Site { shape: DICTIONARY, holder: o.0, slot, ..Site::EMPTY });
            }
            return None;
        }
        // Another place in the source may have looked for the same.
        let site = match self.known_site(o, key) {
            Some(s) => s,
            None => self.find_place(o, key)?,
        };
        linked.places[i as usize].site.set(site);
        (site.slot != MISSING).then_some(site)
    }

    /// `o v` are the last two of the first `n` values on the stack.
    #[inline]
    pub(crate) fn set_cached(&mut self, linked: &Linked, i: u32, n: usize) -> bool {
        let Value::Obj(o) = self.stack[n - 2] else { return false };
        let v = &raw const self.stack[n - 1];
        // SAFETY: a value on the stack, where it stays.
        unsafe { self.set_from(linked, i, o, v, false) }
    }

    /// The same for a value that is copied, or taken from there if `takes` is
    /// true and it worked.
    ///
    /// # Safety
    /// `from` is a value outside of the heap.
    #[inline(always)]
    pub(crate) unsafe fn set_from(&mut self, linked: &Linked, i: u32, o: Obj, from: *const Value, takes: bool) -> bool {
        let site = linked.places[i as usize].site.get();
        let object = self.heap.get(o);
        if object.shape != site.shape {
            return false;
        }
        if site.holder != u32::MAX {
            return site.epoch == self.heap.epoch
                && site.slot as usize == object.slots.len()
                // SAFETY: the caller's promise.
                && unsafe { self.heap.add_from(o, site.holder, from, takes) };
        }
        let slot = &mut self.heap.get_mut(o).slots[site.slot as usize];
        if matches!(slot, Value::Accessor(..)) {
            return false;
        }
        // SAFETY: the same, and `slot` is one in the heap.
        unsafe {
            if slot.owns() {
                std::ptr::drop_in_place(slot);
            }
            if takes { Value::move_to(from, slot) } else { Value::copy_to(from, slot) }
        }
        true
    }

    /// `o.name = v` if that is only about an ordinary property. Otherwise
    /// nothing happens.
    pub(crate) fn set_named_plainly(&mut self, linked: &Linked, i: u32, o: Obj, v: &Value) -> bool {
        let key = linked.places[i as usize].key;
        let shape = self.heap.get(o).shape;
        if shape == NO_SHAPE || !self.is_regular(o, key) {
            return false;
        }
        let epoch = self.heap.epoch;
        if let Some((slot, flags)) = self.heap.slot_in_shape(shape, key) {
            let is_plain = !matches!(self.heap.get(o).slots[slot], Value::Accessor(..));
            if is_plain && flags.has(Flags::WRITABLE) {
                self.heap.get_mut(o).slots[slot] = v.clone();
                linked.places[i as usize].site.set(Site { shape, epoch, holder: u32::MAX, slot: slot as u32 });
                return true;
            }
            return false;
        }
        if self.assign_plainly(o, key, v.clone()).is_err() {
            return false;
        }
        let object = self.heap.get(o);
        if object.shape != NO_SHAPE {
            let (holder, slot) = (object.shape, object.slots.len() as u32 - 1);
            linked.places[i as usize].site.set(Site { shape, epoch, holder, slot });
        }
        true
    }

    /// `key in o` where only looking tells.
    pub(crate) fn has_quickly(&self, o: Obj, key: Key) -> Option<bool> {
        let mut at = Some(o);
        while let Some(o) = at {
            if self.has_plainly(o, key)? {
                return Some(true);
            }
            at = self.heap.proto(o);
        }
        Some(false)
    }

    pub(crate) fn set_named(&mut self, linked: &Linked, i: u32, target: &Value, v: Value) -> Res<()> {
        let key = linked.places[i as usize].key;
        let strict = linked.code.strict;
        let before = match target {
            Value::Obj(o) if self.is_regular(*o, key) && !self.heap.get(*o).lazy => Some((*o, self.heap.get(*o).shape)),
            _ => None,
        };
        // An ordinary property that is there already.
        if let Some((o, shape)) = before.filter(|b| b.1 != NO_SHAPE)
            && let Some((slot, flags)) = self.heap.slot_in_shape(shape, key)
            && flags.has(Flags::WRITABLE)
            && !matches!(self.heap.get(o).slots[slot], Value::Accessor(..))
        {
            self.heap.get_mut(o).slots[slot] = v;
            let epoch = self.heap.epoch;
            linked.places[i as usize].site.set(Site { shape, epoch, holder: u32::MAX, slot: slot as u32 });
            return Ok(());
        }
        self.scoped(&[target.clone(), v.clone()], |vm| vm.assign(target, key, v, strict))?;
        // Remember an own, writable property, or that one was added.
        if let Some((o, shape)) = before.filter(|b| b.1 != NO_SHAPE) {
            let after = self.heap.get(o).shape;
            if after != NO_SHAPE
                && let Some((slot, flags)) = self.heap.slot_in_shape(after, key)
                && flags.has(Flags::WRITABLE)
            {
                let epoch = self.heap.epoch;
                let added = after != shape;
                if added && (slot + 1 != self.heap.get(o).slots.len() || self.heap.slot_in_shape(shape, key).is_some())
                {
                    return Ok(());
                }
                let holder = if added { after } else { u32::MAX };
                if added {
                    self.heap.seek(key);
                }
                linked.places[i as usize].site.set(Site { shape, epoch, holder, slot: slot as u32 });
            }
        }
        Ok(())
    }

    /// A property of an object literal.
    /// An object with the values on top and the names from `i` on.
    pub(crate) fn make_object(&mut self, linked: &Linked, n: usize, i: u32) {
        let site = linked.places[i as usize].site.get();
        let o = self.make_with_room(crate::realm::Proto::Object, n.max(1), || Kind::Ordinary);
        let root = self.heap.get(o).shape;
        if site.shape == root && self.heap.is_shape(site.holder) {
            // Everything is written right where it stays: to move it takes
            // longer than all the rest.
            let object = self.heap.get_mut(o);
            object.shape = site.holder;
            object.slots.fill(&mut self.stack, n);
        } else {
            let values = self.stack.split_off(self.stack.len() - n);
            for (v, crate::object::Named { key, .. }) in values.into_iter().zip(&linked.places[i as usize..]) {
                self.heap.put(o, *key, v, Flags::ALL);
            }
            let object = self.heap.get(o);
            if object.shape != NO_SHAPE && object.slots.len() == n {
                let holder = object.shape;
                linked.places[i as usize].site.set(Site { shape: root, epoch: 0, holder, slot: n as u32 });
            }
        }
        self.stack.push(Value::Obj(o));
    }

    /// Adds a field to an object, which may be of any kind if a constructor has
    /// returned it.
    pub(crate) fn define_field(&mut self, o: Obj, key: Key, v: Value) -> Res<()> {
        if self.define(o, key, &Descriptor::data(v, Flags::ALL))? {
            Ok(())
        } else {
            Err(self.type_error("Cannot define property, object is not extensible"))
        }
    }

    pub(crate) fn define_cached(&mut self, linked: &Linked, i: u32, o: Obj, v: Value) -> Res<()> {
        let site = linked.places[i as usize].site.get();
        let object = self.heap.get(o);
        let (shape, count) = (object.shape, object.slots.len());
        if shape == site.shape && site.slot as usize == count && self.heap.add_cached(o, site.holder, v.clone()) {
            return Ok(());
        }
        let key = linked.places[i as usize].key;
        let object = self.heap.get(o);
        if !matches!(object.kind, Kind::Ordinary) || !object.extensible || self.heap.find(o, key).is_some() {
            return self.scoped(std::slice::from_ref(&v), |vm| vm.define_field(o, key, v.clone()));
        }
        self.heap.put(o, key, v, Flags::ALL);
        let object = self.heap.get(o);
        if shape != NO_SHAPE && object.shape != NO_SHAPE && object.slots.len() == count + 1 {
            linked.places[i as usize].site.set(Site { shape, epoch: 0, holder: object.shape, slot: count as u32 });
        }
        Ok(())
    }

    pub(crate) fn get_global(&mut self, linked: &Linked, i: u32, must_exist: bool) -> Res {
        let site = linked.places[i as usize].site.get();
        if site.shape == LEXICAL {
            let v = self.heap.cell(crate::value::CellId(site.holder)).clone();
            if !v.is_empty() {
                return Ok(v);
            }
        } else if let Some(v) = self.cached(linked, i, &Value::Obj(self.global)) {
            return Ok(v);
        }
        let key = linked.places[i as usize].key;
        if let Some((c, _)) = self.lexicals.get(&key).copied() {
            linked.places[i as usize].site.set(Site { shape: LEXICAL, holder: c.0, ..Site::EMPTY });
            let v = self.heap.cell(c).clone();
            if v.is_empty() {
                let name = self.heap.atoms.text(key).to_text();
                return Err(self.reference_error(&format!("Cannot access '{name}' before initialization")));
            }
            return Ok(v);
        }
        let global = self.global;
        if must_exist && !self.scoped(&[], |vm| vm.has(global, key))? {
            let name = self.heap.atoms.text(key).to_text();
            return Err(self.reference_error(&format!("{name} is not defined")));
        }
        // One that is missing may still be an error the next time.
        if self.heap.get(global).shape == NO_SHAPE {
            self.remember(linked, i, global, key);
        } else if let Some(site) = self.find_place(global, key).filter(|s| s.slot != MISSING) {
            linked.places[i as usize].site.set(site);
        }
        self.scoped(&[], |vm| vm.get(global, key))
    }

    /// The same for an ordinary variable whose place is known. Otherwise
    /// nothing happens.
    #[inline]
    pub(crate) fn set_global_quickly(&mut self, linked: &Linked, i: u32, v: &Value) -> bool {
        let place = &linked.places[i as usize];
        let (site, key, global) = (place.site.get(), place.key, self.global);
        if site.shape == LEXICAL {
            self.heap.set_cell(crate::value::CellId(site.holder), v.clone());
            return true;
        }
        let is_own = site.shape == self.heap.get(global).shape && site.holder == u32::MAX && site.slot != MISSING;
        // Whoever has read it does not know whether it can be changed.
        let can_change = |f: Flags| f.has(Flags::WRITABLE);
        if !is_own || !self.heap.slot_in_shape(site.shape, key).is_some_and(|(_, f)| can_change(f)) {
            return false;
        }
        let to = &mut self.heap.get_mut(global).slots[site.slot as usize];
        if matches!(to, Value::Accessor(..)) {
            return false;
        }
        *to = v.clone();
        true
    }

    pub(crate) fn set_global(&mut self, linked: &Linked, i: u32, v: Value) -> Res<()> {
        let site = linked.places[i as usize].site.get();
        if site.shape == LEXICAL {
            // It can be changed, and has a value.
            self.heap.set_cell(crate::value::CellId(site.holder), v);
            return Ok(());
        }
        let key = linked.places[i as usize].key;
        if let Some((c, constant)) = self.lexicals.get(&key).copied() {
            let name = |vm: &Vm| vm.heap.atoms.text(key).to_text();
            if self.heap.cell(c).is_empty() {
                let name = name(self);
                return Err(self.reference_error(&format!("Cannot access '{name}' before initialization")));
            }
            if constant {
                let name = name(self);
                return Err(self.type_error(&format!("Assignment to constant variable '{name}'.")));
            }
            self.heap.set_cell(c, v);
            linked.places[i as usize].site.set(Site { shape: LEXICAL, holder: c.0, ..Site::EMPTY });
            return Ok(());
        }
        let (global, strict) = (self.global, linked.code.strict);
        if self.heap.get(global).shape == linked.places[i as usize].site.get().shape
            && let Some(old) = self.cached(linked, i, &Value::Obj(global))
        {
            drop(old);
            if self.heap.find(global, key).is_some_and(|s| s.flags.has(Flags::WRITABLE)) {
                self.heap.store(global, key, v);
                return Ok(());
            }
        }
        self.scoped(std::slice::from_ref(&v), |vm| {
            if strict && !vm.has(global, key)? {
                let name = vm.heap.atoms.text(key).to_text();
                return Err(vm.reference_error(&format!("{name} is not defined")));
            }
            vm.assign(&Value::Obj(global), key, v.clone(), strict)
        })?;
        self.remember(linked, i, global, key);
        Ok(())
    }

    // ---- Computed names ----

    /// `o[key]` for the elements of lists and strings.
    #[inline]
    pub(crate) fn element(&self, o: &Value, key: &Value) -> Option<Value> {
        let Value::Num(n) = key else { return None };
        let i = *n as usize;
        if i as f64 != *n {
            return None;
        }
        match o {
            Value::Obj(o) => match self.heap.kind(*o) {
                Kind::Array(items) => items.get(i).filter(|v| !v.is_empty()).cloned(),
                Kind::Arguments(items) => {
                    items.get(i).filter(|v| !v.is_empty()).map(|v| crate::eval::unshared(self, v.clone()))
                }
                Kind::Typed(_) => self.typed_get(*o, i),
                _ => None,
            },
            Value::Str(s) if i < s.len() => Some(Value::Str(s.slice(i, i + 1))),
            _ => None,
        }
    }

    pub(crate) fn get_computed(&mut self, o: &Value, key: &Value) -> Res {
        if o.is_nullish() {
            let (what, name) = (self.display(o), self.display(key));
            return Err(self.type_error(&format!("Cannot read properties of {what} (reading '{name}')")));
        }
        if let (Value::Obj(o), Value::Num(i)) = (o, key)
            && let Some(v) = self.host_item(*o, *i)
        {
            return Ok(self.keep(v));
        }
        let key = self.to_key(key)?;
        self.get_v(o, key)
    }

    /// `o[key] = v` for existing elements and the one after the last; the
    /// three are on top of the stack.
    #[inline]
    pub(crate) fn set_element(&mut self, n: usize) -> bool {
        let (Value::Obj(o), Value::Num(key)) = (&self.stack[n - 3], &self.stack[n - 2]) else { return false };
        let (o, i) = (*o, *key as usize);
        if i as f64 != *key {
            return false;
        }
        let v = &self.stack[n - 1];
        let object = self.heap.get(o);
        if object.frozen {
            return false;
        }
        match &object.kind {
            Kind::Typed(_) => {
                let Value::Num(_) = v else { return false };
                let v = v.clone();
                self.typed_store(o, i, &v)
            }
            Kind::Array(items) => {
                let count = items.len();
                if i > count || i < count && items[i].is_empty() || i == count && !object.extensible {
                    return false;
                }
                // Somebody may have defined setters for numbers.
                if i == count && (self.indexed_protos || o == self.protos[crate::realm::Proto::Array as usize]) {
                    return false;
                }
                let v = v.clone();
                if i == count {
                    if object.shape == NO_SHAPE {
                        return false;
                    }
                    self.heap.debt += size_of::<Value>();
                }
                if let Kind::Array(items) = self.heap.kind_mut(o) {
                    if i == count { items.push(v) } else { items[i] = v }
                }
                true
            }
            _ => false,
        }
    }

    /// Whether a missing element is not found in a prototype either.
    pub(crate) fn holes_are_empty(&self, o: Obj) -> bool {
        !self.indexed_protos
            && self.heap.get(o).shape != NO_SHAPE
            && self.heap.proto(o) == Some(self.proto(crate::realm::Proto::Array))
    }

    // ---- What the interpreter does at once, if nothing is unusual ----

    /// `define_cached`, unless the object is something else than usual.
    pub(crate) fn define_quickly(&mut self, linked: &Linked, i: u32, o: Obj, v: &Value) -> bool {
        let site = linked.places[i as usize].site.get();
        let object = self.heap.get(o);
        if object.shape == site.shape && site.slot as usize == object.slots.len() {
            // SAFETY: whoever calls this has it on the stack.
            return unsafe { self.heap.add_from(o, site.holder, v, false) };
        }
        if !self.is_open(o, linked.places[i as usize].key) {
            return false;
        }
        self.define_cached(linked, i, o, v.clone()).is_ok()
    }

    /// Whether a property can simply be added.
    fn is_open(&self, o: Obj, key: Key) -> bool {
        let object = self.heap.get(o);
        matches!(object.kind, Kind::Ordinary) && object.extensible && !object.lazy && !self.heap.has(o, key)
    }

    pub(crate) fn define_method_quickly(&mut self, o: Obj, key: &Value, f: &Value, listed: bool) -> bool {
        let key = match key {
            Value::Str(s) => self.heap.atoms.key(s),
            Value::Sym(key) => *key,
            _ => return false,
        };
        if key.as_index().is_some() || !self.is_open(o, key) {
            return false;
        }
        self.make_method(f, o);
        self.heap.put(o, key, f.clone(), Flags::HIDDEN.set(Flags::ENUMERABLE, listed));
        true
    }

    /// `{...from}`
    pub(crate) fn copy_quickly(&mut self, from: Obj, to: Obj) -> bool {
        if self.heap.copy_all(from, to) {
            return true;
        }
        let object = self.heap.get(to);
        if from == to || !matches!(object.kind, Kind::Ordinary) || !object.extensible {
            return false;
        }
        let Some(names) = self.heap.plain_names(from) else { return false };
        for (i, key) in names.into_iter().enumerate() {
            let v = self.heap.get(from).slots[i].clone();
            self.heap.put(to, key, v, Flags::ALL);
        }
        true
    }

    /// Where a private name is, or null.
    #[inline]
    pub(crate) fn private_at(&mut self, o: Obj, key: Key) -> *const Value {
        let site = match self.known_site(o, key) {
            Some(s) => s,
            None if self.heap.get(o).shape != NO_SHAPE && self.heap.has(o, key) => match self.find_place(o, key) {
                Some(s) => s,
                None => return std::ptr::null(),
            },
            None => return std::ptr::null(),
        };
        if site.holder != u32::MAX { std::ptr::null() } else { &self.heap.get(o).slots[site.slot as usize] }
    }

    pub(crate) fn set_private_quickly(&mut self, o: Obj, key: Key, v: &Value) -> bool {
        let object = self.heap.get(o);
        if object.shape == NO_SHAPE {
            return false;
        }
        match self.heap.slot_in_shape(object.shape, key) {
            Some((i, flags)) if flags.has(Flags::WRITABLE) && !matches!(object.slots[i], Value::Accessor(..)) => {
                self.heap.get_mut(o).slots[i] = v.clone();
                true
            }
            _ => false,
        }
    }

    // ---- Private names ----

    fn private_name(&self, key: &Value) -> (Key, String) {
        match key {
            Value::Sym(key) => (*key, self.heap.atoms.text(*key).to_text()),
            _ => (k::NAME, String::new()),
        }
    }

    pub(crate) fn get_private(&mut self, o: &Value, key: &Value) -> Res {
        let (key, name) = self.private_name(key);
        let found = o.as_obj().and_then(|o| self.heap.find(o, key));
        match found.map(|s| s.value) {
            Some(Value::Accessor(Some(g), _)) => self.call(&Value::Obj(g.obj()), o.clone(), &[]),
            Some(Value::Accessor(None, _)) => Err(self.type_error(&format!("'#{name}' was defined without a getter"))),
            Some(v) => Ok(v),
            None => Err(self.type_error(&format!(
                "Cannot read private member #{name} from an object whose class did not declare it"
            ))),
        }
    }

    pub(crate) fn set_private(&mut self, o: &Value, key: &Value, v: Value) -> Res<()> {
        let (key, name) = self.private_name(key);
        let Some((o, s)) = o.as_obj().and_then(|o| Some((o, self.heap.find(o, key)?))) else {
            return Err(self.type_error(&format!(
                "Cannot write private member #{name} to an object whose class did not declare it"
            )));
        };
        match s.value {
            Value::Accessor(_, Some(f)) => self.call(&Value::Obj(f.obj()), Value::Obj(o), &[v]).map(drop),
            _ if s.flags.has(Flags::WRITABLE) => {
                self.heap.store(o, key, v);
                Ok(())
            }
            _ => Err(self.type_error(&format!("'#{name}' cannot be assigned"))),
        }
    }

    pub fn name_of(&mut self, o: Obj) -> Str {
        match self.get(o, k::NAME) {
            Ok(Value::Str(s)) => s,
            _ => Str::default(),
        }
    }
}

impl PartialEq<Obj> for Value {
    fn eq(&self, o: &Obj) -> bool {
        matches!(self, Value::Obj(x) if x == o)
    }
}
