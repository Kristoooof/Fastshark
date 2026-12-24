use crate::code::Source;
use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::Value;
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::Function);
    // The prototype of functions is one itself.
    *vm.heap.kind_mut(p) =
        Kind::Native(Box::new(NativeFunction { f: nothing, quick: None, is_constructor: false, data: Vec::new() }));
    vm.heap.put(p, k::LENGTH, Value::Num(0.0), Flags::CONFIGURABLE);
    vm.heap.put(p, k::NAME, Value::str(""), Flags::CONFIGURABLE);
    vm.constructor("Function", 1, construct, Proto::Function);
    vm.methods(p, &[("call", 1, call), ("apply", 2, apply), ("bind", 1, bind), ("toString", 0, to_string)]);
    let f = vm.native("[Symbol.hasInstance]", 1, has_instance);
    vm.heap.put(p, k::HAS_INSTANCE, Value::Obj(f), Flags::NONE);

    for (name, proto, tag) in [
        ("GeneratorFunction", Proto::GeneratorFunction, "function*"),
        ("AsyncGeneratorFunction", Proto::AsyncGeneratorFunction, "async function*"),
        ("AsyncFunction", Proto::AsyncFunction, "async function"),
    ] {
        let p = vm.proto(proto);
        let c = vm.constructor_for(name, 1, construct, p);
        if let Kind::Native(n) = vm.heap.kind_mut(c) {
            n.data = vec![Value::str(tag)];
        }
        vm.tag(p, name);
    }
}

fn nothing(_: &mut Vm, _: Call) -> Res {
    Ok(Value::Undefined)
}

/// `new Function("a", "b", "return a + b")`
fn construct(vm: &mut Vm, c: Call) -> Res {
    let args = vm.args(c).to_vec();
    let parts: Vec<String> = args.iter().map(|a| vm.to_str(a).map(|s| s.to_text())).collect::<Res<_>>()?;
    let (body, params) = parts.split_last().map_or((String::new(), &[][..]), |(b, p)| (b.clone(), p));
    let keyword = match vm.heap.kind(c.callee) {
        Kind::Native(n) => n.data.first().map_or("function".into(), |v| vm.display(v)),
        _ => "function".into(),
    };
    let text = format!("({keyword} anonymous({}\n) {{\n{body}\n}})", params.join(","));
    let source = Source::new("anonymous", &text);
    let code = crate::parser::parse_function(&text).and_then(|f| crate::compiler::compile_function(&f, source));
    let code = code.map_err(|e| vm.syntax_error(&e.message))?;
    vm.run_code(&code)
}

/// These two are usually done without calling them, see `Vm::straighten`.
pub(crate) const CALL: Native = call;
pub(crate) const APPLY: Native = apply;

fn call(vm: &mut Vm, c: Call) -> Res {
    let (f, this) = (vm.this(c), vm.arg(c, 0));
    let args = vm.args(c).get(1..).unwrap_or_default().to_vec();
    vm.call(&f, this, &args)
}

fn apply(vm: &mut Vm, c: Call) -> Res {
    let (f, this, list) = (vm.this(c), vm.arg(c, 0), vm.arg(c, 1));
    let args = if list.is_nullish() { Vec::new() } else { vm.list(&list)? };
    vm.call(&f, this, &args)
}

fn bind(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    let Value::Obj(target) = this else { return Err(vm.type_error("Bind must be called on a function")) };
    if !vm.is_callable(&this) {
        return Err(vm.type_error("Bind must be called on a function"));
    }
    let args = vm.args(c).get(1..).unwrap_or_default().to_vec();
    let name = vm.name_of(target);
    let length = vm.get(target, k::LENGTH)?;
    let length = if let Value::Num(n) = length { (n - args.len() as f64).max(0.0) } else { 0.0 };
    let bound = Bound { target, this: vm.arg(c, 0), args };
    let proto = vm.get_proto(target)?;
    let f = vm.alloc(proto, Kind::Bound(Box::new(bound)));
    vm.heap.put(f, k::LENGTH, Value::Num(length), Flags::CONFIGURABLE);
    let name = vm.text(format!("bound {}", name.to_text()));
    vm.heap.put(f, k::NAME, name, Flags::CONFIGURABLE);
    Ok(Value::Obj(f))
}

fn to_string(vm: &mut Vm, c: Call) -> Res {
    let this = vm.this(c);
    if !vm.is_callable(&this) {
        return Err(vm.wrong_this("Function.prototype.toString"));
    }
    let Value::Obj(f) = this else { return Ok(Value::Undefined) };
    if let Kind::Function(closure) = vm.heap.kind(f) {
        let code = &closure.code.code;
        let text = code.source.text.get(code.range.0 as usize..code.range.1 as usize).unwrap_or_default().to_string();
        return Ok(vm.text(text));
    }
    let name = vm.name_of(f).to_text();
    Ok(vm.text(format!("function {name}() {{ [native code] }}")))
}

fn has_instance(vm: &mut Vm, c: Call) -> Res {
    let (f, v) = (vm.this(c), vm.arg(c, 0));
    if !vm.is_callable(&f) {
        return Ok(Value::Bool(false));
    }
    let Value::Obj(f) = f else { return Ok(Value::Bool(false)) };
    vm.has_instance(&v, f).map(Value::Bool)
}
