//! Objects whose behaviour a script defines.

use crate::heap::{Flags, Slot};
use crate::object::*;
use crate::props::Descriptor;
use crate::realm::{Proto, k};
use crate::value::{Key, Obj, Value};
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
            if let Some(own) = vm.heap.find(target, key)
                && !own.flags.has(Flags::CONFIGURABLE)
                && !own.flags.has(Flags::WRITABLE)
                && !matches!(own.value, Value::Accessor(..))
                && !own.value.same_value(&v)
            {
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
            Ok(vm.call_trap(handler, &f, &[Value::Obj(target), name, v, receiver.clone()])?.truthy())
        })
    }

    pub fn proxy_has(&mut self, o: Obj, key: Key) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::HAS)?;
        let Some(f) = f else { return self.has(target, key) };
        let name = self.key_value(key);
        Ok(self.call_trap(handler, &f, &[Value::Obj(target), name])?.truthy())
    }

    pub fn proxy_delete(&mut self, o: Obj, key: Key) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::DELETE_PROPERTY)?;
        let Some(f) = f else { return self.delete(target, key) };
        let name = self.key_value(key);
        Ok(self.call_trap(handler, &f, &[Value::Obj(target), name])?.truthy())
    }

    pub fn proxy_get_own(&mut self, o: Obj, key: Key) -> Res<Option<Slot>> {
        let (target, handler, f) = self.trap(o, k::GET_OWN_PROPERTY_DESCRIPTOR)?;
        let Some(f) = f else { return self.get_own(target, key) };
        let name = self.key_value(key);
        let d = self.call_trap(handler, &f, &[Value::Obj(target), name])?;
        if d.is_undefined() {
            return Ok(None);
        }
        let d = self.to_descriptor(&d)?;
        let flags = Flags::NONE
            .set(Flags::WRITABLE, d.writable == Some(true))
            .set(Flags::ENUMERABLE, d.enumerable == Some(true))
            .set(Flags::CONFIGURABLE, d.configurable == Some(true));
        let value = if d.get.is_some() || d.set.is_some() {
            Value::Accessor(d.get.flatten(), d.set.flatten())
        } else {
            d.value.unwrap_or_default()
        };
        Ok(Some(Slot { value, flags }))
    }

    pub fn proxy_define(&mut self, o: Obj, key: Key, d: &Descriptor) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::DEFINE_PROPERTY)?;
        let Some(f) = f else { return self.define(target, key, d) };
        let name = self.key_value(key);
        let d = self.from_descriptor(d);
        Ok(self.call_trap(handler, &f, &[Value::Obj(target), name, d])?.truthy())
    }

    pub fn proxy_own_keys(&mut self, o: Obj) -> Res<Vec<Key>> {
        let (target, handler, f) = self.trap(o, k::OWN_KEYS)?;
        let Some(f) = f else { return self.own_keys(target) };
        let list = self.call_trap(handler, &f, &[Value::Obj(target)])?;
        let items = self.list(&list)?;
        items
            .iter()
            .map(|v| match v {
                Value::Str(_) | Value::Sym(_) => self.to_key(v),
                _ => Err(self.type_error("proxy ownKeys may only contain strings and symbols")),
            })
            .collect()
    }

    pub fn proxy_get_proto(&mut self, o: Obj) -> Res<Option<Obj>> {
        let (target, handler, f) = self.trap(o, k::GET_PROTOTYPE_OF)?;
        let Some(f) = f else { return self.get_proto(target) };
        match self.call_trap(handler, &f, &[Value::Obj(target)])? {
            Value::Obj(p) => Ok(Some(p)),
            Value::Null => Ok(None),
            _ => Err(self.type_error("proxy getPrototypeOf returned neither object nor null")),
        }
    }

    pub fn proxy_set_proto(&mut self, o: Obj, proto: Option<Obj>) -> Res<bool> {
        let (target, handler, f) = self.trap(o, k::SET_PROTOTYPE_OF)?;
        let Some(f) = f else { return self.set_proto(target, proto) };
        let p = proto.map_or(Value::Null, Value::Obj);
        Ok(self.call_trap(handler, &f, &[Value::Obj(target), p])?.truthy())
    }

    pub fn is_extensible(&mut self, o: Obj) -> Res<bool> {
        if !matches!(self.heap.kind(o), Kind::Proxy(..)) {
            return Ok(self.heap.get(o).extensible);
        }
        let (target, handler, f) = self.trap(o, k::IS_EXTENSIBLE)?;
        let Some(f) = f else { return self.is_extensible(target) };
        Ok(self.call_trap(handler, &f, &[Value::Obj(target)])?.truthy())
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
        Ok(self.call_trap(handler, &f, &[Value::Obj(target)])?.truthy())
    }

    pub fn proxy_call(&mut self, o: Obj, this: Value, args: Vec<Value>, new_target: Option<Obj>) -> Res {
        let name = if new_target.is_some() { k::CONSTRUCT } else { k::APPLY };
        let (target, handler, f) = self.trap(o, name)?;
        let t = Value::Obj(target);
        if let Some(n) = new_target {
            if !self.is_constructor(&t) {
                return Err(self.type_error("not a constructor"));
            }
            let Some(f) = f else { return self.construct(&t, &args, Some(if n == o { target } else { n })) };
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

    pub fn to_descriptor(&mut self, v: &Value) -> Res<Descriptor> {
        let Value::Obj(o) = v else {
            let what = self.display(v);
            return Err(self.type_error(&format!("Property description must be an object: {what}")));
        };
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
            Value::Accessor(g, f) => (d.get, d.set) = (Some(*g), Some(*f)),
            v => (d.value, d.writable) = (Some(v.clone()), Some(s.flags.has(Flags::WRITABLE))),
        }
        self.from_descriptor(&d)
    }
}
