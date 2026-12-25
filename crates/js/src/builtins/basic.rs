//! `Boolean`, `Symbol` and the errors.

use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, SYMBOLS, k};
use crate::value::{AtomKind, Key, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::Boolean);
    *vm.heap.kind_mut(p) = Kind::Primitive(Value::Bool(false));
    vm.constructor("Boolean", 1, boolean, Proto::Boolean);
    vm.methods(p, &[("toString", 0, boolean_to_string), ("valueOf", 0, boolean_value)]);

    let c = vm.constructor("Symbol", 0, symbol, Proto::Symbol);
    for name in SYMBOLS {
        let key = all_symbols(name);
        vm.constant(c, name.trim_start_matches("Symbol."), Value::Sym(key));
    }
    vm.methods(c, &[("for", 1, symbol_for), ("keyFor", 1, symbol_key_for)]);
    let p = vm.proto(Proto::Symbol);
    vm.methods(p, &[("toString", 0, symbol_to_string), ("valueOf", 0, symbol_value)]);
    vm.getter(p, "description", symbol_description);
    let f = vm.native("[Symbol.toPrimitive]", 1, symbol_value);
    vm.heap.put(p, k::TO_PRIMITIVE, Value::Obj(f), Flags::CONFIGURABLE);
    vm.tag(p, "Symbol");

    let error = vm.constructor("Error", 1, new_error, Proto::Error);
    vm.method(error, "captureStackTrace", 1, capture_stack);
    vm.method(error, "isError", 1, |vm, c| {
        let v = vm.arg(c, 0);
        Ok(Value::Bool(v.as_obj().is_some_and(|o| vm.is_error(o))))
    });
    let p = vm.proto(Proto::Error);
    vm.define_hidden(p, k::NAME, Value::str("Error"));
    vm.define_hidden(p, k::MESSAGE, Value::str(""));
    vm.method(p, "toString", 0, error_to_string);
    let all: [(&str, Proto, Native); 7] = [
        ("TypeError", Proto::TypeError, |vm, c| make_error(vm, c, Proto::TypeError)),
        ("RangeError", Proto::RangeError, |vm, c| make_error(vm, c, Proto::RangeError)),
        ("SyntaxError", Proto::SyntaxError, |vm, c| make_error(vm, c, Proto::SyntaxError)),
        ("ReferenceError", Proto::ReferenceError, |vm, c| make_error(vm, c, Proto::ReferenceError)),
        ("EvalError", Proto::EvalError, |vm, c| make_error(vm, c, Proto::EvalError)),
        ("URIError", Proto::UriError, |vm, c| make_error(vm, c, Proto::UriError)),
        ("AggregateError", Proto::AggregateError, |vm, c| make_error(vm, c, Proto::AggregateError)),
    ];
    for (name, proto, f) in all {
        let length = if name == "AggregateError" { 2 } else { 1 };
        let c = vm.constructor(name, length, f, proto);
        vm.heap.set_proto(c, Some(error));
        let p = vm.proto(proto);
        vm.define_hidden(p, k::NAME, Value::str(name));
        vm.define_hidden(p, k::MESSAGE, Value::str(""));
    }
}

fn all_symbols(name: &str) -> Key {
    let i = SYMBOLS.iter().position(|s| *s == name).unwrap_or(0);
    Key::atom((crate::realm::NAMES.len() + i) as u32)
}

// ---- Boolean ----

fn boolean(vm: &mut Vm, c: Call) -> Res {
    let v = Value::Bool(vm.arg(c, 0).truthy());
    if c.new_target.is_none() {
        return Ok(v);
    }
    vm.new_for(c, Proto::Boolean, Kind::Primitive(v)).map(Value::Obj)
}

fn boolean_value(vm: &mut Vm, c: Call) -> Res {
    match vm.this(c) {
        v @ Value::Bool(_) => return Ok(v),
        Value::Obj(o) => {
            if let Kind::Primitive(v @ Value::Bool(_)) = vm.heap.kind(o) {
                return Ok(v.clone());
            }
        }
        _ => {}
    }
    Err(vm.wrong_this("Boolean.prototype.valueOf"))
}

fn boolean_to_string(vm: &mut Vm, c: Call) -> Res {
    let v = boolean_value(vm, c)?;
    Ok(Value::Str(vm.to_str(&v)?))
}

// ---- Symbol ----

fn symbol(vm: &mut Vm, c: Call) -> Res {
    if c.new_target.is_some() {
        return Err(vm.type_error("Symbol is not a constructor"));
    }
    let d = vm.arg(c, 0);
    let text = if d.is_undefined() { vm.nameless.clone() } else { vm.to_str(&d)? };
    Ok(Value::Sym(vm.heap.atoms.symbol(text)))
}

fn symbol_for(vm: &mut Vm, c: Call) -> Res {
    let name = vm.arg(c, 0);
    let name = vm.to_str(&name)?;
    if let Some(s) = vm.symbols.get(&name) {
        return Ok(Value::Sym(*s));
    }
    let s = vm.heap.atoms.symbol(name.clone());
    vm.symbols.insert(name, s);
    Ok(Value::Sym(s))
}

fn symbol_key_for(vm: &mut Vm, c: Call) -> Res {
    let Value::Sym(s) = vm.arg(c, 0) else { return Err(vm.type_error("not a symbol")) };
    let found = vm.symbols.iter().find(|(_, v)| **v == s).map(|(n, _)| n.clone());
    Ok(found.map_or(Value::Undefined, Value::Str))
}

fn this_symbol(vm: &mut Vm, c: Call) -> Res<Key> {
    match vm.this(c) {
        Value::Sym(s) => return Ok(s),
        Value::Obj(o) => {
            if let Kind::Primitive(Value::Sym(s)) = vm.heap.kind(o) {
                return Ok(*s);
            }
        }
        _ => {}
    }
    Err(vm.wrong_this("Symbol.prototype method"))
}

fn symbol_value(vm: &mut Vm, c: Call) -> Res {
    this_symbol(vm, c).map(Value::Sym)
}

fn symbol_to_string(vm: &mut Vm, c: Call) -> Res {
    let s = this_symbol(vm, c)?;
    let text = vm.display(&Value::Sym(s));
    Ok(vm.text(text))
}

fn symbol_description(vm: &mut Vm, c: Call) -> Res {
    let s = this_symbol(vm, c)?;
    debug_assert!(vm.heap.atoms.kind(s) == AtomKind::Symbol);
    let text = vm.heap.atoms.text(s);
    Ok(if text.ptr_eq(&vm.nameless) { Value::Undefined } else { Value::Str(text) })
}

// ---- Errors ----

fn new_error(vm: &mut Vm, c: Call) -> Res {
    make_error(vm, c, Proto::Error)
}

pub fn make_error(vm: &mut Vm, c: Call, proto: Proto) -> Res {
    let e = vm.new_for(c, proto, Kind::Error)?;
    let first = usize::from(proto == Proto::AggregateError);
    let (message, options) = (vm.arg(c, first), vm.arg(c, first + 1));
    if !message.is_undefined() {
        let m = vm.to_str(&message)?;
        vm.define_hidden(e, k::MESSAGE, Value::Str(m));
    }
    if let Value::Obj(o) = options
        && vm.has(o, k::CAUSE)?
    {
        let cause = vm.get(o, k::CAUSE)?;
        vm.define_hidden(e, k::CAUSE, cause);
    }
    if proto == Proto::AggregateError {
        let list = vm.arg(c, 0);
        let items = vm.collect_items(&list)?;
        let items = vm.new_array(items);
        vm.define_hidden(e, k::ERRORS, Value::Obj(items));
    }
    vm.add_stack(e);
    Ok(Value::Obj(e))
}

fn capture_stack(vm: &mut Vm, c: Call) -> Res {
    if let Value::Obj(o) = vm.arg(c, 0) {
        vm.add_stack(o);
    }
    Ok(Value::Undefined)
}

fn error_to_string(vm: &mut Vm, c: Call) -> Res {
    let Value::Obj(o) = vm.this(c) else { return Err(vm.wrong_this("Error.prototype.toString")) };
    let (name, message) = (vm.get(o, k::NAME)?, vm.get(o, k::MESSAGE)?);
    let name = if name.is_undefined() { "Error".into() } else { vm.to_str(&name)?.to_text() };
    let message = if message.is_undefined() { String::new() } else { vm.to_str(&message)?.to_text() };
    Ok(vm.text(match (name.is_empty(), message.is_empty()) {
        (_, true) => name,
        (true, _) => message,
        _ => format!("{name}: {message}"),
    }))
}
