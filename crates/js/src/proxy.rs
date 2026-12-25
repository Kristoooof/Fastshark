//! Objects whose behaviour a script defines.

use crate::heap::{Flags, Slot};
use crate::object::*;
use crate::props::Descriptor;
use crate::realm::{Proto, k};
use crate::value::{Fun, HashSet, Key, Obj, Value};
use crate::vm::Vm;

impl Vm {
    /// Target, handler and the function for an operation, if there is one.
    fn trap(&mut self, o: Obj, name: Key) -> Res<(Obj, Obj, Option<Value>)> {
        let Kind::Proxy(parts, _) = self.heap.kind(o) else { return Err(self.type_error("not a proxy")) };
        let Some((target, handler)) = *parts else {
            return Err(self.type_error("Cannot perform an operation on a proxy that has been revoked"));
        };
        let f = self.get(handler, name)?;
        if f.is_nullish() {
            return Ok((target, handler, None));
        }
        if !self.is_callable(&f) {
            return Err(self.type_error("proxy trap is not a function"));
        }
        Ok((target, handler, Some(f)))
    }

    fn call_trap(&mut self, handler: Obj, f: &Value, args: &[Value]) -> Res {
        self.call(f, Value::Obj(handler), args)
    }

    pub fn proxy_get(&mut self, o: Obj, key: Key, receiver: &Value) -> Res {
        self.scoped(&[Value::Obj(o), receiver.clone()], |vm| {
            let (target, handler, f) = vm.trap(o, k::GET)?;
            let Some(f) = f else { return vm.get_with(target, key, receiver) };
            let name = vm.key_value(key);
            let v = vm.call_trap(handler, &f, &[Value::Obj(target), name, receiver.clone()])?;
            vm.keep(v.clone());
            let own = vm.get_own(target, key)?;
            let wrong = own.filter(|s| !s.flags.has(Flags::CONFIGURABLE)).is_some_and(|own| match own.value {
                Value::Accessor(None, _) => !v.is_undefined(),
                Value::Accessor(..) => false,
                x => !own.flags.has(Flags::WRITABLE) && !x.same_value(&v),
            });
            if wrong {
                return Err(vm.type_error("proxy must report the same value for a read-only property"));
            }
            Ok(v)
        })
    }

    pub fn proxy_set(&mut self, o: Obj, key: Key, v: Value, receiver: &Value) -> Res<bool> {
        self.scoped(&[Value::Obj(o), receiver.clone(), v.clone()], |vm| {
            let (target, handler, f) = vm.trap(o, k::SET)?;
            let Some(f) = f else {
                return vm.set_with(target, key, v, receiver);
            };
            let name = vm.key_value(key);
            if !vm.call_trap(handler, &f, &[Value::Obj(target), name, v.clone(), receiver.clone()])?.truthy() {
                return Ok(false);
            }
            let own = vm.get_own(target, key)?;
            let wrong = own.filter(|s| !s.flags.has(Flags::CONFIGURABLE)).is_some_and(|own| match own.value {
                Value::Accessor(_, None) => true,
                Value::Accessor(..) => false,
                x => !own.flags.has(Flags::WRITABLE) && !x.same_value(&v),
            });
            if wrong {
                return Err(vm.type_error("proxy cannot change a read-only property"));
            }
            Ok(true)
        })
    }

    pub fn proxy_has(&mut self, o: Obj, key: Key) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::HAS)?;
        let Some(f) = f else { return self.has(target, key) };
        let name = self.key_value(key);
        let found = self.call_trap(handler, &f, &[Value::Obj(target), name])?.truthy();
        if !found
            && let Some(own) = self.get_own(target, key)?
            && (!own.flags.has(Flags::CONFIGURABLE) || !self.is_extensible(target)?)
        {
            return Err(self.type_error("proxy cannot hide this property"));
        }
        Ok(found)
    }

    pub fn proxy_delete(&mut self, o: Obj, key: Key) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::DELETE_PROPERTY)?;
        let Some(f) = f else { return self.delete(target, key) };
        let name = self.key_value(key);
        let gone = self.call_trap(handler, &f, &[Value::Obj(target), name])?.truthy();
        if gone
            && let Some(own) = self.get_own(target, key)?
            && (!own.flags.has(Flags::CONFIGURABLE) || !self.is_extensible(target)?)
        {
            return Err(self.type_error("proxy cannot delete this property"));
        }
        Ok(gone)
    }

    pub fn proxy_get_own(&mut self, o: Obj, key: Key) -> Res<Option<Slot>> {
        let (target, handler, f) = self.trap(o, k::GET_OWN_PROPERTY_DESCRIPTOR)?;
        let Some(f) = f else { return self.get_own(target, key) };
        let name = self.key_value(key);
        let d = self.call_trap(handler, &f, &[Value::Obj(target), name])?;
        let own = self.get_own(target, key)?;
        let wrong = |vm: &mut Vm| vm.type_error("proxy has reported an impossible property descriptor");
        if d.is_undefined() {
            if let Some(own) = own
                && (!own.flags.has(Flags::CONFIGURABLE) || !self.is_extensible(target)?)
            {
                return Err(wrong(self));
            }
            return Ok(None);
        }
        if !matches!(d, Value::Obj(_)) {
            return Err(wrong(self));
        }
        let extensible = self.is_extensible(target)?;
        let mut d = self.to_descriptor(&d)?;
        d.complete();
        let fits = d.fits(extensible, own.as_ref());
        let is_fixed = own.as_ref().is_some_and(|s| !s.flags.has(Flags::CONFIGURABLE));
        let was_writable = own.is_some_and(|s| s.flags.has(Flags::WRITABLE));
        if !fits || d.configurable == Some(false) && (!is_fixed || d.writable == Some(false) && was_writable) {
            return Err(wrong(self));
        }
        let flags = Flags::NONE
            .set(Flags::WRITABLE, d.writable == Some(true))
            .set(Flags::ENUMERABLE, d.enumerable == Some(true))
            .set(Flags::CONFIGURABLE, d.configurable == Some(true));
        let value = if d.get.is_some() || d.set.is_some() {
            Value::accessor(d.get.flatten(), d.set.flatten())
        } else {
            d.value.unwrap_or_default()
        };
        Ok(Some(Slot { value, flags }))
    }

    pub fn proxy_define(&mut self, o: Obj, key: Key, d: &Descriptor) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::DEFINE_PROPERTY)?;
        let Some(f) = f else { return self.define(target, key, d) };
        let name = self.key_value(key);
        let v = self.from_descriptor(d);
        if !self.call_trap(handler, &f, &[Value::Obj(target), name, v])?.truthy() {
            return Ok(false);
        }
        let own = self.get_own(target, key)?;
        let extensible = self.is_extensible(target)?;
        let fixes = d.configurable == Some(false);
        let ok = match &own {
            None => extensible && !fixes,
            Some(s) => {
                let is_fixed = !s.flags.has(Flags::CONFIGURABLE);
                let hides = is_fixed && s.flags.has(Flags::WRITABLE) && d.writable == Some(false);
                d.fits(extensible, own.as_ref()) && (!fixes || is_fixed) && !hides
            }
        };
        if ok { Ok(true) } else { Err(self.type_error("proxy cannot define this property")) }
    }

    pub fn proxy_own_keys(&mut self, o: Obj) -> Res<Vec<Key>> {
        let (target, handler, f) = self.trap(o, k::OWN_KEYS)?;
        let Some(f) = f else { return self.own_keys(target) };
        let list = self.call_trap(handler, &f, &[Value::Obj(target)])?;
        let items = self.list(&list)?;
        let mut keys = Vec::with_capacity(items.len());
        let mut seen = HashSet::default();
        for v in &items {
            let key = match v {
                Value::Str(_) | Value::Sym(_) => self.to_key(v)?,
                _ => return Err(self.type_error("proxy ownKeys may only contain strings and symbols")),
            };
            if !seen.insert(key) {
                return Err(self.type_error("proxy ownKeys may not contain anything twice"));
            }
            keys.push(key);
        }
        let extensible = self.is_extensible(target)?;
        let own = self.own_keys(target)?;
        for key in &own {
            let is_fixed = self.get_own(target, *key)?.is_some_and(|s| !s.flags.has(Flags::CONFIGURABLE));
            if (is_fixed || !extensible) && !seen.contains(key) {
                return Err(self.type_error("proxy ownKeys has left out a property"));
            }
        }
        if !extensible && own.len() != keys.len() {
            return Err(self.type_error("proxy ownKeys has added a property"));
        }
        Ok(keys)
    }

    pub fn proxy_get_proto(&mut self, o: Obj) -> Res<Option<Obj>> {
        let (target, handler, f) = self.trap(o, k::GET_PROTOTYPE_OF)?;
        let Some(f) = f else { return self.get_proto(target) };
        let proto = match self.call_trap(handler, &f, &[Value::Obj(target)])? {
            Value::Obj(p) => Some(p),
            Value::Null => None,
            _ => return Err(self.type_error("proxy getPrototypeOf returned neither object nor null")),
        };
        if !self.is_extensible(target)? && self.get_proto(target)? != proto {
            return Err(self.type_error("proxy must report the real prototype of this object"));
        }
        Ok(proto)
    }

    pub fn proxy_set_proto(&mut self, o: Obj, proto: Option<Obj>) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::SET_PROTOTYPE_OF)?;
        let Some(f) = f else { return self.set_proto(target, proto) };
        let p = proto.map_or(Value::Null, Value::Obj);
        if !self.call_trap(handler, &f, &[Value::Obj(target), p])?.truthy() {
            return Ok(false);
        }
        if !self.is_extensible(target)? && self.get_proto(target)? != proto {
            return Err(self.type_error("proxy cannot change the prototype of this object"));
        }
        Ok(true)
    }

    pub fn is_extensible(&mut self, o: Obj) -> Res<bool> {
        if !matches!(self.heap.kind(o), Kind::Proxy(..)) {
            return Ok(self.heap.get(o).extensible);
        }
        let (target, handler, f) = self.trap(o, k::IS_EXTENSIBLE)?;
        let Some(f) = f else { return self.is_extensible(target) };
        let r = self.call_trap(handler, &f, &[Value::Obj(target)])?.truthy();
        if r != self.is_extensible(target)? {
            return Err(self.type_error("proxy must report whether the object is extensible"));
        }
        Ok(r)
    }

    pub fn prevent_extensions(&mut self, o: Obj) -> Res<bool> {
        if !matches!(self.heap.kind(o), Kind::Proxy(..)) {
            self.materialize(o);
            if let Kind::Typed(t) = self.heap.kind(o)
                && (t.declared.is_none()
                    || matches!(self.heap.kind(t.buffer), Kind::Buffer(_)) && self.buffer_max(t.buffer).is_some())
            {
                return Ok(false);
            }
            self.heap.get_mut(o).extensible = false;
            return Ok(true);
        }
        let (target, handler, f) = self.trap(o, k::PREVENT_EXTENSIONS)?;
        let Some(f) = f else { return self.prevent_extensions(target) };
        let r = self.call_trap(handler, &f, &[Value::Obj(target)])?.truthy();
        if r && self.is_extensible(target)? {
            return Err(self.type_error("proxy cannot say this while the object is extensible"));
        }
        Ok(r)
    }

    pub fn proxy_call(&mut self, o: Obj, this: Value, args: Vec<Value>, new_target: Option<Obj>) -> Res {
        let name = if new_target.is_some() { k::CONSTRUCT } else { k::APPLY };
        let (target, handler, f) = self.trap(o, name)?;
        let t = Value::Obj(target);
        if let Some(n) = new_target {
            if !self.is_constructor(&t) {
                return Err(self.type_error("not a constructor"));
            }
            let Some(f) = f else { return self.construct(&t, &args, Some(n)) };
            let list = self.new_array(args);
            let r = self.call_trap(handler, &f, &[t, Value::Obj(list), Value::Obj(n)])?;
            return if let Value::Obj(_) = r {
                Ok(r)
            } else {
                Err(self.type_error("proxy construct must return an object"))
            };
        }
        let Some(f) = f else { return self.call(&t, this, &args) };
        let list = self.new_array(args);
        self.call_trap(handler, &f, &[t, this, Value::Obj(list)])
    }

    // ---- Descriptors as objects ----

    /// What an object literal with a value says, if nothing about it needs a
    /// closer look.
    fn plain_descriptor(&mut self, o: Obj) -> Option<Descriptor> {
        let object = self.heap.get(o);
        if self.heap.proto(o) != Some(self.proto(Proto::Object)) || !matches!(object.kind, Kind::Ordinary) {
            return None;
        }
        let mut read = |key: Key| self.plain_value(o, key);
        let (enumerable, configurable) = (read(k::ENUMERABLE)?, read(k::CONFIGURABLE)?);
        let (value, writable) = (read(k::VALUE)?, read(k::WRITABLE)?);
        let (get, set) = (read(k::GET)?, read(k::SET)?);
        let odd = |f: &Option<Value>| f.as_ref().is_some_and(|f| !f.is_undefined() && !self.is_callable(f));
        let has_accessor = get.is_some() || set.is_some();
        let is_wrong = odd(&get) || odd(&set) || has_accessor && (value.is_some() || writable.is_some());
        let d = Descriptor {
            enumerable: enumerable.map(|v| v.truthy()),
            configurable: configurable.map(|v| v.truthy()),
            value,
            writable: writable.map(|v| v.truthy()),
            get: get.map(|f| f.as_obj()),
            set: set.map(|f| f.as_obj()),
        };
        (!is_wrong).then_some(d)
    }

    pub fn to_descriptor(&mut self, v: &Value) -> Res<Descriptor> {
        let Value::Obj(o) = v else {
            let what = self.display(v);
            return Err(self.type_error(&format!("Property description must be an object: {what}")));
        };
        if let Some(d) = self.plain_descriptor(*o) {
            return Ok(d);
        }
        let mut read = |key: Key| -> Res<Option<Value>> {
            if self.has(*o, key)? { self.get(*o, key).map(Some) } else { Ok(None) }
        };
        let mut d = Descriptor {
            enumerable: read(k::ENUMERABLE)?.map(|v| v.truthy()),
            configurable: read(k::CONFIGURABLE)?.map(|v| v.truthy()),
            value: read(k::VALUE)?,
            writable: read(k::WRITABLE)?.map(|v| v.truthy()),
            ..Default::default()
        };
        let (get, set) = (read(k::GET)?, read(k::SET)?);
        for (v, to) in [(get, &mut d.get), (set, &mut d.set)] {
            match v {
                None => {}
                Some(Value::Undefined) => *to = Some(None),
                Some(f) if self.is_callable(&f) => *to = Some(f.as_obj()),
                Some(_) => return Err(self.type_error("Getter and setter must be functions")),
            }
        }
        if (d.get.is_some() || d.set.is_some()) && (d.value.is_some() || d.writable.is_some()) {
            return Err(self.type_error("Invalid property descriptor. Cannot both specify accessors and a value"));
        }
        Ok(d)
    }

    pub fn from_descriptor(&mut self, d: &Descriptor) -> Value {
        let o = self.new_object(Proto::Object, Kind::Ordinary);
        let accessor = |f: &Option<Option<Obj>>| f.map(|f| f.map_or(Value::Undefined, Value::Obj));
        let all = [
            (k::VALUE, d.value.clone()),
            (k::WRITABLE, d.writable.map(Value::Bool)),
            (k::GET, accessor(&d.get)),
            (k::SET, accessor(&d.set)),
            (k::ENUMERABLE, d.enumerable.map(Value::Bool)),
            (k::CONFIGURABLE, d.configurable.map(Value::Bool)),
        ];
        for (key, v) in all {
            if let Some(v) = v {
                self.heap.put(o, key, v, Flags::ALL);
            }
        }
        Value::Obj(o)
    }

    pub fn slot_descriptor(&mut self, s: &Slot) -> Value {
        let mut d = Descriptor {
            enumerable: Some(s.flags.has(Flags::ENUMERABLE)),
            configurable: Some(s.flags.has(Flags::CONFIGURABLE)),
            ..Default::default()
        };
        match &s.value {
            Value::Accessor(g, f) => (d.get, d.set) = (Some(g.map(Fun::obj)), Some(f.map(Fun::obj))),
            v => (d.value, d.writable) = (Some(v.clone()), Some(s.flags.has(Flags::WRITABLE))),
        }
        self.from_descriptor(&d)
    }
}
