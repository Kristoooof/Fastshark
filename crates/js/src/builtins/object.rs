use crate::heap::Flags;
use crate::object::*;
use crate::props::Descriptor;
use crate::realm::{Proto, k};
use crate::value::{Obj, Str, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let c = vm.constructor("Object", 1, construct, Proto::Object);
    vm.methods(
        c,
        &[
            ("assign", 2, assign),
            ("create", 2, create),
            ("defineProperty", 3, define_property),
            ("defineProperties", 2, define_properties),
            ("entries", 1, entries),
            ("freeze", 1, freeze),
            ("fromEntries", 1, from_entries),
            ("getOwnPropertyDescriptor", 2, get_descriptor),
            ("getOwnPropertyDescriptors", 1, get_descriptors),
            ("getOwnPropertyNames", 1, get_names),
            ("getOwnPropertySymbols", 1, get_symbols),
            ("getPrototypeOf", 1, get_prototype_of),
            ("groupBy", 2, group_by),
            ("hasOwn", 2, has_own),
            ("is", 2, is),
            ("isExtensible", 1, is_extensible),
            ("isFrozen", 1, is_frozen),
            ("isSealed", 1, is_sealed),
            ("keys", 1, keys),
            ("preventExtensions", 1, prevent_extensions),
            ("seal", 1, seal),
            ("setPrototypeOf", 2, set_prototype_of),
            ("values", 1, values),
        ],
    );
    let p = vm.proto(Proto::Object);
    vm.methods(
        p,
        &[
            ("hasOwnProperty", 1, has_own_property),
            ("isPrototypeOf", 1, is_prototype_of),
            ("propertyIsEnumerable", 1, property_is_enumerable),
            ("toString", 0, to_string),
            ("toLocaleString", 0, to_locale_string),
            ("valueOf", 0, value_of),
            ("__defineGetter__", 2, old_define_getter),
            ("__defineSetter__", 2, old_define_setter),
            ("__lookupGetter__", 1, old_lookup_getter),
            ("__lookupSetter__", 1, old_lookup_setter),
        ],
    );
    vm.accessor(p, k::PROTO, "__proto__", get_proto, Some(set_proto));

    let r = vm.plain_object();
    vm.tag(r, "Reflect");
    vm.methods(
        r,
        &[
            ("apply", 3, reflect_apply),
            ("construct", 2, reflect_construct),
            ("defineProperty", 3, reflect_define),
            ("deleteProperty", 2, reflect_delete),
            ("get", 2, reflect_get),
            ("getOwnPropertyDescriptor", 2, reflect_get_descriptor),
            ("getPrototypeOf", 1, reflect_get_prototype),
            ("has", 2, reflect_has),
            ("isExtensible", 1, reflect_is_extensible),
            ("ownKeys", 1, reflect_own_keys),
            ("preventExtensions", 1, reflect_prevent_extensions),
            ("set", 3, reflect_set),
            ("setPrototypeOf", 2, reflect_set_prototype),
        ],
    );
    vm.set_global_value("Reflect", Value::Obj(r));

    let proxy = vm.native("Proxy", 2, new_proxy);
    if let Kind::Native(n) = vm.heap.kind_mut(proxy) {
        n.is_constructor = true;
    }
    vm.method(proxy, "revocable", 2, revocable);
    vm.set_global_value("Proxy", Value::Obj(proxy));
}

fn construct(vm: &mut Vm, c: Call) -> Res {
    if c.new_target.is_some_and(|n| n != c.callee) {
        return vm.new_for(c, Proto::Object, Kind::Ordinary).map(Value::Obj);
    }
    let v = vm.arg(c, 0);
    if v.is_nullish() { Ok(Value::Obj(vm.plain_object())) } else { vm.to_object(&v).map(Value::Obj) }
}

fn object_arg(vm: &mut Vm, c: Call, i: usize) -> Res<Obj> {
    let v = vm.arg(c, i);
    if let Value::Obj(o) = v {
        return Ok(o);
    }
    if v.is_all() {
        return Ok(vm.all_object());
    }
    let what = vm.display(&v);
    Err(vm.type_error(&format!("{what} is not an object")))
}

fn assign(vm: &mut Vm, c: Call) -> Res {
    let to = vm.arg(c, 0);
    let to = vm.to_object(&to)?;
    for i in 1..c.argc {
        let from = vm.arg(c, i);
        if from.is_nullish() {
            continue;
        }
        let from = vm.to_object(&from)?;
        if let Some(keys) = vm.heap.plain_names(from).filter(|_| from != to) {
            // Setters of the target may change the source.
            let shape = vm.heap.get(from).shape;
            for (i, key) in keys.into_iter().enumerate() {
                let object = vm.heap.get(from);
                let v = if object.shape == shape {
                    object.slots[i].clone()
                } else if vm.get_own(from, key)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE)) {
                    vm.get(from, key)?
                } else {
                    continue;
                };
                vm.put(to, key, v)?;
            }
            continue;
        }
        for key in vm.own_keys(from)? {
            if vm.get_own(from, key)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE)) {
                let v = vm.get(from, key)?;
                vm.put(to, key, v)?;
            }
        }
    }
    Ok(Value::Obj(to))
}

fn create(vm: &mut Vm, c: Call) -> Res {
    let proto = match vm.arg(c, 0) {
        Value::Obj(p) => Some(p),
        Value::Null => None,
        v => {
            let what = vm.display(&v);
            return Err(vm.type_error(&format!("Object prototype may only be an Object or null: {what}")));
        }
    };
    let o = vm.alloc(proto, Kind::Ordinary);
    let props = vm.arg(c, 1);
    if !props.is_undefined() {
        define_all(vm, o, &props)?;
    }
    Ok(Value::Obj(o))
}

fn define_all(vm: &mut Vm, o: Obj, props: &Value) -> Res<()> {
    let props = vm.to_object(props)?;
    for key in vm.own_keys(props)? {
        if vm.get_own(props, key)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE)) {
            let d = vm.get(props, key)?;
            let d = vm.to_descriptor(&d)?;
            define(vm, o, key, &d)?;
        }
    }
    Ok(())
}

fn define(vm: &mut Vm, o: Obj, key: crate::value::Key, d: &Descriptor) -> Res<()> {
    if vm.define(o, key, d)? {
        return Ok(());
    }
    let name = vm.heap.atoms.text(key).to_text();
    Err(vm.type_error(&format!("Cannot redefine property: {name}")))
}

fn define_property(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let (key, d) = (vm.arg(c, 1), vm.arg(c, 2));
    let key = vm.to_key(&key)?;
    let d = vm.to_descriptor(&d)?;
    define(vm, o, key, &d)?;
    Ok(Value::Obj(o))
}

fn define_properties(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let props = vm.arg(c, 1);
    define_all(vm, o, &props)?;
    Ok(Value::Obj(o))
}

fn list(vm: &mut Vm, c: Call, f: impl Fn(&mut Vm, Value, Value) -> Value, values: bool) -> Res {
    let v = vm.arg(c, 0);
    let o = vm.to_object(&v)?;
    if let Some(names) = vm.heap.plain_names(o) {
        // Nothing of the page runs here, so nothing changes in between.
        let mut all = Vec::with_capacity(names.len());
        for (i, key) in names.into_iter().enumerate() {
            let v = if values { vm.heap.get(o).slots[i].clone() } else { Value::Undefined };
            let name = vm.key_value(key);
            all.push(f(vm, name, v));
        }
        return Ok(Value::Obj(vm.new_array(all)));
    }
    let out = vm.new_array(Vec::new());
    for key in vm.own_keys(o)? {
        if vm.is_symbol(key) || !vm.get_own(o, key)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE)) {
            continue;
        }
        let v = if values { vm.get(o, key)? } else { Value::Undefined };
        let name = vm.key_value(key);
        let v = f(vm, name, v);
        if let Kind::Array(items) = vm.heap.kind_mut(out) {
            items.push(v);
        }
    }
    Ok(Value::Obj(out))
}

fn keys(vm: &mut Vm, c: Call) -> Res {
    list(vm, c, |_, key, _| key, false)
}
fn values(vm: &mut Vm, c: Call) -> Res {
    list(vm, c, |_, _, v| v, true)
}
fn entries(vm: &mut Vm, c: Call) -> Res {
    list(vm, c, |vm, key, v| Value::Obj(vm.new_array(vec![key, v])), true)
}

fn from_entries(vm: &mut Vm, c: Call) -> Res {
    let (o, items) = (vm.plain_object(), vm.arg(c, 0));
    vm.iterate(&items, |vm, e| {
        let Value::Obj(e) = e else {
            let what = vm.display(&e);
            return Err(vm.type_error(&format!("Iterator value {what} is not an entry object")));
        };
        let (key, v) = (vm.get_index(e, 0)?, vm.get_index(e, 1)?);
        let key = vm.to_key(&key)?;
        vm.define(o, key, &Descriptor::data(v, Flags::ALL))
    })?;
    Ok(Value::Obj(o))
}

fn group_by(vm: &mut Vm, c: Call) -> Res {
    let (items, f) = (vm.arg(c, 0), vm.callback(c, 1)?);
    let o = vm.alloc(None, Kind::Ordinary);
    let mut i = 0;
    vm.iterate(&items, |vm, v| {
        let key = vm.call(&f, Value::Undefined, &[v.clone(), Value::from(i)])?;
        let key = vm.to_key(&key)?;
        i += 1;
        let group = match vm.heap.find(o, key).map(|s| s.value) {
            Some(Value::Obj(g)) => g,
            _ => {
                let g = vm.new_array(Vec::new());
                vm.heap.put(o, key, Value::Obj(g), Flags::ALL);
                g
            }
        };
        if let Kind::Array(items) = vm.heap.kind_mut(group) {
            items.push(v);
        }
        Ok(true)
    })?;
    Ok(Value::Obj(o))
}

fn restrict(vm: &mut Vm, c: Call, freeze: bool) -> Res {
    let v = vm.arg(c, 0);
    if let Value::Obj(o) = v {
        if let Kind::Proxy(..) | Kind::Namespace(_) | Kind::Typed(_) = vm.heap.kind(o) {
            if !vm.prevent_extensions(o)? {
                return Err(vm.type_error("Cannot prevent extensions"));
            }
            for key in vm.own_keys(o)? {
                let mut d = Descriptor { configurable: Some(false), ..Default::default() };
                if freeze {
                    let Some(s) = vm.get_own(o, key)? else { continue };
                    d.writable = (!matches!(s.value, Value::Accessor(..))).then_some(false);
                }
                define(vm, o, key, &d)?;
            }
        } else {
            vm.materialize(o);
            vm.heap.restrict(o, freeze);
        }
    }
    Ok(v)
}

fn freeze(vm: &mut Vm, c: Call) -> Res {
    restrict(vm, c, true)
}
fn seal(vm: &mut Vm, c: Call) -> Res {
    restrict(vm, c, false)
}

fn is_restricted(vm: &mut Vm, c: Call, frozen: bool) -> Res {
    let Value::Obj(o) = vm.arg(c, 0) else { return Ok(Value::Bool(true)) };
    if vm.is_extensible(o)? {
        return Ok(Value::Bool(false));
    }
    for key in vm.own_keys(o)? {
        let Some(s) = vm.get_own(o, key)? else { continue };
        let is_data = !matches!(s.value, Value::Accessor(..));
        if s.flags.has(Flags::CONFIGURABLE) || frozen && is_data && s.flags.has(Flags::WRITABLE) {
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn is_frozen(vm: &mut Vm, c: Call) -> Res {
    is_restricted(vm, c, true)
}
fn is_sealed(vm: &mut Vm, c: Call) -> Res {
    is_restricted(vm, c, false)
}

fn is_extensible(vm: &mut Vm, c: Call) -> Res {
    match vm.arg(c, 0) {
        Value::Obj(o) => vm.is_extensible(o).map(Value::Bool),
        _ => Ok(Value::Bool(false)),
    }
}

fn prevent_extensions(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    if let Value::Obj(o) = v
        && !vm.prevent_extensions(o)?
    {
        return Err(vm.type_error("Cannot prevent extensions"));
    }
    Ok(v)
}

fn get_descriptor(vm: &mut Vm, c: Call) -> Res {
    let (o, key) = (vm.arg(c, 0), vm.arg(c, 1));
    let o = vm.to_object(&o)?;
    let key = vm.to_key(&key)?;
    Ok(match made(vm, o, key)? {
        Some(s) => descriptor_of(vm, o, key, s),
        None => Value::Undefined,
    })
}

/// The property itself. The platform makes some only when they are asked for:
/// their getters are marked with the same name as the `faces` of others.
fn made(vm: &mut Vm, o: Obj, key: crate::value::Key) -> Res<Option<crate::heap::Slot>> {
    let slot = vm.get_own(o, key)?;
    if let Some(Value::Accessor(Some(get), _)) = slot.as_ref().map(|s| &s.value)
        && let Some(mark) = vm.faces
        && let get = get.obj()
        && vm.heap.has(get, mark)
    {
        // That may fail for a prototype, but the property is there then.
        let _ = vm.call(&Value::Obj(get), Value::Obj(o), &[]);
        return vm.get_own(o, key);
    }
    Ok(slot)
}

fn descriptor_of(vm: &mut Vm, o: Obj, key: crate::value::Key, mut s: crate::heap::Slot) -> Value {
    if !s.flags.has(Flags::WRITABLE)
        && let Some(faces) = vm.faces.and_then(|f| vm.heap.find(o, f)).and_then(|s| s.value.as_obj())
        && let Some(getter) = vm.heap.find(faces, key).and_then(|s| s.value.as_obj())
    {
        s.value = Value::Accessor(Some(getter.into()), None);
    }
    vm.slot_descriptor(&s)
}

fn get_descriptors(vm: &mut Vm, c: Call) -> Res {
    let o = vm.arg(c, 0);
    let o = vm.to_object(&o)?;
    let out = vm.plain_object();
    for key in vm.own_keys(o)? {
        if let Some(s) = vm.get_own(o, key)? {
            let d = descriptor_of(vm, o, key, s);
            vm.heap.put(out, key, d, Flags::ALL);
        }
    }
    Ok(Value::Obj(out))
}

fn own_names(vm: &mut Vm, c: Call, symbols: bool) -> Res {
    let o = vm.arg(c, 0);
    let o = vm.to_object(&o)?;
    let keys = vm.own_keys(o)?;
    let names = keys.into_iter().filter(|key| vm.is_symbol(*key) == symbols).map(|key| vm.key_value(key)).collect();
    Ok(Value::Obj(vm.new_array(names)))
}

fn get_names(vm: &mut Vm, c: Call) -> Res {
    own_names(vm, c, false)
}
fn get_symbols(vm: &mut Vm, c: Call) -> Res {
    own_names(vm, c, true)
}

fn get_prototype_of(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let o = vm.to_object(&v)?;
    Ok(vm.get_proto(o)?.map_or(Value::Null, Value::Obj))
}

fn prototype_arg(vm: &mut Vm, c: Call) -> Res<Option<Obj>> {
    match vm.arg(c, 1) {
        Value::Obj(p) => Ok(Some(p)),
        Value::Null => Ok(None),
        v => {
            let what = vm.display(&v);
            Err(vm.type_error(&format!("Object prototype may only be an Object or null: {what}")))
        }
    }
}

fn set_prototype_of(vm: &mut Vm, c: Call) -> Res {
    let (v, proto) = (vm.arg(c, 0), prototype_arg(vm, c)?);
    if v.is_nullish() {
        return Err(vm.type_error("Object.setPrototypeOf called on null or undefined"));
    }
    if let Value::Obj(o) = v
        && !vm.set_proto(o, proto)?
    {
        return Err(vm.type_error("Cannot set prototype: the object is not extensible or the chain is cyclic"));
    }
    Ok(v)
}

fn is(vm: &mut Vm, c: Call) -> Res {
    Ok(Value::Bool(vm.arg(c, 0).same_value(&vm.arg(c, 1))))
}

fn has_own(vm: &mut Vm, c: Call) -> Res {
    let (o, key) = (vm.arg(c, 0), vm.arg(c, 1));
    let o = vm.to_object(&o)?;
    let key = vm.to_key(&key)?;
    Ok(Value::Bool(match vm.has_plainly(o, key) {
        Some(has) => has,
        None => vm.get_own(o, key)?.is_some(),
    }))
}

fn has_own_property(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    let key = vm.to_key(&key)?;
    let o = vm.this_object(c)?;
    Ok(Value::Bool(match vm.has_plainly(o, key) {
        Some(has) => has,
        None => vm.get_own(o, key)?.is_some(),
    }))
}

fn is_prototype_of(vm: &mut Vm, c: Call) -> Res {
    let Value::Obj(mut o) = vm.arg(c, 0) else { return Ok(Value::Bool(false)) };
    let this = vm.this_object(c)?;
    while let Some(p) = vm.get_proto(o)? {
        if p == this {
            return Ok(Value::Bool(true));
        }
        o = p;
    }
    Ok(Value::Bool(false))
}

fn property_is_enumerable(vm: &mut Vm, c: Call) -> Res {
    let key = vm.arg(c, 0);
    let key = vm.to_key(&key)?;
    let o = vm.this_object(c)?;
    Ok(Value::Bool(vm.get_own(o, key)?.is_some_and(|s| s.flags.has(Flags::ENUMERABLE))))
}

fn to_string(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    tag_of(vm, &this)
}

/// `[object Something]`
pub fn tag_of(vm: &mut Vm, v: &Value) -> Res {
    let o = match v {
        Value::Undefined => return Ok(Value::str("[object Undefined]")),
        Value::Null => return Ok(Value::str("[object Null]")),
        v => vm.to_object(v)?,
    };
    let is_list = super::array::is_list(vm, &Value::Obj(o))?;
    let tag = vm.get(o, k::TO_STRING_TAG)?;
    if let Value::Str(s) = tag {
        return Ok(Value::Str(Str::new("[object ").concat(&s).concat(&Str::new("]"))));
    }
    let name = match vm.heap.kind(o) {
        _ if is_list => "Array",
        Kind::Arguments(_) => "Arguments",
        Kind::Error => "Error",
        Kind::Date(_) => "Date",
        Kind::RegExp(_) => "RegExp",
        Kind::Primitive(Value::Str(_)) => "String",
        Kind::Primitive(Value::Num(_)) => "Number",
        Kind::Primitive(Value::Bool(_)) => "Boolean",
        Kind::Host(class, _) => class.name,
        kind if kind.is_callable() => "Function",
        _ => "Object",
    };
    Ok(vm.text(format!("[object {name}]")))
}

fn to_locale_string(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    vm.call_method(&this, k::TO_STRING, &[])
}

fn value_of(vm: &mut Vm, c: Call) -> Res {
    vm.this_object(c).map(Value::Obj)
}

fn get_proto(vm: &mut Vm, c: Call) -> Res {
    let o = vm.this_object(c)?;
    Ok(vm.get_proto(o)?.map_or(Value::Null, Value::Obj))
}

fn set_proto(vm: &mut Vm, c: Call) -> Res {
    if vm.this(c).is_nullish() {
        return Err(vm.type_error("Object.prototype.__proto__ called on null or undefined"));
    }
    let p = match vm.arg(c, 0) {
        Value::Obj(p) => Some(p),
        Value::Null => None,
        _ => return Ok(Value::Undefined),
    };
    if let Value::Obj(o) = vm.this(c)
        && !vm.set_proto(o, p)?
    {
        return Err(vm.type_error("Cyclic __proto__ value"));
    }
    Ok(Value::Undefined)
}

fn old_define(vm: &mut Vm, c: Call, getter: bool) -> Res {
    let o = vm.this_object(c)?;
    let (key, f) = (vm.arg(c, 0), vm.callback(c, 1)?);
    let key = vm.to_key(&key)?;
    let mut d = Descriptor { enumerable: Some(true), configurable: Some(true), ..Default::default() };
    *(if getter { &mut d.get } else { &mut d.set }) = Some(f.as_obj());
    define(vm, o, key, &d)?;
    Ok(Value::Undefined)
}
fn old_define_getter(vm: &mut Vm, c: Call) -> Res {
    old_define(vm, c, true)
}
fn old_define_setter(vm: &mut Vm, c: Call) -> Res {
    old_define(vm, c, false)
}

fn old_lookup(vm: &mut Vm, c: Call, getter: bool) -> Res {
    let mut at = Some(vm.this_object(c)?);
    let key = vm.arg(c, 0);
    let key = vm.to_key(&key)?;
    while let Some(o) = at {
        if let Some(s) = vm.get_own(o, key)? {
            let Value::Accessor(g, f) = s.value else { return Ok(Value::Undefined) };
            return Ok(if getter { g } else { f }.map_or(Value::Undefined, |f| Value::Obj(f.obj())));
        }
        at = vm.get_proto(o)?;
    }
    Ok(Value::Undefined)
}
fn old_lookup_getter(vm: &mut Vm, c: Call) -> Res {
    old_lookup(vm, c, true)
}
fn old_lookup_setter(vm: &mut Vm, c: Call) -> Res {
    old_lookup(vm, c, false)
}

// ---- Reflect ----

fn reflect_apply(vm: &mut Vm, c: Call) -> Res {
    let (f, this, list) = (vm.callback(c, 0)?, vm.arg(c, 1), vm.arg(c, 2));
    let args = vm.list(&list)?;
    vm.call(&f, this, &args)
}

fn reflect_construct(vm: &mut Vm, c: Call) -> Res {
    let (f, list) = (vm.arg(c, 0), vm.arg(c, 1));
    let target = if c.argc > 2 { vm.arg(c, 2) } else { f.clone() };
    if !vm.is_constructor(&f) || !vm.is_constructor(&target) {
        return Err(vm.type_error("not a constructor"));
    }
    let args = vm.list(&list)?;
    vm.construct(&f, &args, target.as_obj())
}

fn reflect_define(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let (key, d) = (vm.arg(c, 1), vm.arg(c, 2));
    let key = vm.to_key(&key)?;
    let d = vm.to_descriptor(&d)?;
    vm.define(o, key, &d).map(Value::Bool)
}

fn reflect_delete(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let key = vm.arg(c, 1);
    let key = vm.to_key(&key)?;
    vm.delete(o, key).map(Value::Bool)
}

fn reflect_get(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let key = vm.arg(c, 1);
    let key = vm.to_key(&key)?;
    let receiver = if c.argc > 2 { vm.arg(c, 2) } else { Value::Obj(o) };
    vm.get_with(o, key, &receiver)
}

fn reflect_set(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let (key, v) = (vm.arg(c, 1), vm.arg(c, 2));
    let key = vm.to_key(&key)?;
    let receiver = if c.argc > 3 { vm.arg(c, 3) } else { Value::Obj(o) };
    vm.set_with(o, key, v, &receiver).map(Value::Bool)
}

fn reflect_get_descriptor(vm: &mut Vm, c: Call) -> Res {
    object_arg(vm, c, 0)?;
    get_descriptor(vm, c)
}

fn reflect_get_prototype(vm: &mut Vm, c: Call) -> Res {
    object_arg(vm, c, 0)?;
    get_prototype_of(vm, c)
}

fn reflect_set_prototype(vm: &mut Vm, c: Call) -> Res {
    let (o, p) = (object_arg(vm, c, 0)?, prototype_arg(vm, c)?);
    vm.set_proto(o, p).map(Value::Bool)
}

fn reflect_has(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let key = vm.arg(c, 1);
    let key = vm.to_key(&key)?;
    vm.has(o, key).map(Value::Bool)
}

fn reflect_is_extensible(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    vm.is_extensible(o).map(Value::Bool)
}

fn reflect_own_keys(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    let keys = vm.own_keys(o)?.into_iter().map(|key| vm.key_value(key)).collect();
    Ok(Value::Obj(vm.new_array(keys)))
}

fn reflect_prevent_extensions(vm: &mut Vm, c: Call) -> Res {
    let o = object_arg(vm, c, 0)?;
    vm.prevent_extensions(o).map(Value::Bool)
}

// ---- Proxy ----

fn make_proxy(vm: &mut Vm, c: Call) -> Res<Obj> {
    let (Value::Obj(target), Value::Obj(handler)) = (vm.arg(c, 0), vm.arg(c, 1)) else {
        return Err(vm.type_error("Cannot create proxy with a non-object as target or handler"));
    };
    let callable = vm.heap.kind(target).is_callable();
    Ok(vm.alloc(None, Kind::Proxy(Some((target, handler)), callable)))
}

fn new_proxy(vm: &mut Vm, c: Call) -> Res {
    if c.new_target.is_none() {
        return Err(vm.type_error("Constructor Proxy requires 'new'"));
    }
    make_proxy(vm, c).map(Value::Obj)
}

fn revocable(vm: &mut Vm, c: Call) -> Res {
    let p = make_proxy(vm, c)?;
    let revoke = vm.native_with(
        "",
        0,
        |vm, c| {
            if let Kind::Native(n) = vm.heap.kind(c.callee)
                && let Value::Obj(p) = n.data[0]
                && let Kind::Proxy(parts, _) = vm.heap.kind_mut(p)
            {
                *parts = None;
            }
            Ok(Value::Undefined)
        },
        vec![Value::Obj(p)],
    );
    let o = vm.plain_object();
    let (proxy, name) = (vm.heap.key("proxy"), vm.heap.key("revoke"));
    vm.heap.put(o, proxy, Value::Obj(p), Flags::ALL);
    vm.heap.put(o, name, Value::Obj(revoke), Flags::ALL);
    Ok(Value::Obj(o))
}
