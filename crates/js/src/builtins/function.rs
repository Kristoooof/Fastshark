use crate::code::Source;
use crate::heap::Flags;
use crate::object::*;
use crate::realm::{Proto, k};
use crate::value::{Str, Value};
use crate::vm::{Call, Vm};

pub fn install(vm: &mut Vm) {
    let p = vm.proto(Proto::Function);
    // The prototype of functions is one itself.
    *vm.heap.kind_mut(p) = Kind::Native(Box::new(NativeFunction {
        f: nothing,
        quick: None,
        field: None,
        is_constructor: false,
        realm: vm.realm,
        data: Vec::new(),
    }));
    vm.heap.put(p, k::LENGTH, Value::Num(0.0), Flags::CONFIGURABLE);
    vm.heap.put(p, k::NAME, Value::str(""), Flags::CONFIGURABLE);
    vm.constructor("Function", 1, construct, Proto::Function);
    vm.methods(p, &[("call", 1, call), ("apply", 2, apply), ("bind", 1, bind), ("toString", 0, to_string)]);
    // Strict functions refuse to tell; others had something there once.
    let refuse = vm.native("", 0, |vm, c| {
        if let Value::Obj(f) = vm.this(c)
            && let Kind::Function(f) = vm.heap.kind(f)
            && !f.code.code.strict
            && !(f.code.code.is_async || f.code.code.is_generator)
            && f.code.code.kind == crate::ast::FunctionKind::Normal
        {
            return Ok(Value::Undefined);
        }
        Err(vm.type_error("'caller', 'callee', and 'arguments' may not be accessed here"))
    });
    vm.heap.put(refuse, k::LENGTH, Value::Num(0.0), Flags::NONE);
    vm.heap.put(refuse, k::NAME, Value::str(""), Flags::NONE);
    vm.heap.get_mut(refuse).extensible = false;
    vm.refuses = Some(refuse);
    for key in [k::CALLER, k::ARGUMENTS] {
        vm.heap.put(p, key, Value::accessor(Some(refuse), Some(refuse)), Flags::CONFIGURABLE);
    }
    let f = vm.native("[Symbol.hasInstance]", 1, has_instance);
    vm.heap.put(p, k::HAS_INSTANCE, Value::Obj(f), Flags::NONE);

    for (name, proto, tag) in [
        ("GeneratorFunction", Proto::GeneratorFunction, "function*"),
        ("AsyncGeneratorFunction", Proto::AsyncGeneratorFunction, "async function*"),
        ("AsyncFunction", Proto::AsyncFunction, "async function"),
    ] {
        let p = vm.proto(proto);
        let c = vm.constructor_for(name, 1, construct, p);
        let function = vm.global_value("Function");
        vm.heap.set_proto(c, function.as_obj());
        vm.heap.put(p, k::CONSTRUCTOR, Value::Obj(c), Flags::CONFIGURABLE);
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
    let parts: Vec<String> = args.iter().map(|a| vm.to_str(a).map(|s| s.to_source())).collect::<Res<_>>()?;
    let (body, params) = parts.split_last().map_or((String::new(), &[][..]), |(b, p)| (b.clone(), p));
    let keyword = match vm.heap.kind(c.callee) {
        Kind::Native(n) => n.data.first().map_or("function".into(), |v| vm.display(v)),
        _ => "function".into(),
    };
    if vm.guard.is_some() {
        vm.may_run(&format!("({keyword} anonymous({}\n) {{\n{body}\n}})", params.join(",")))?;
    }
    // Neither part may end the function on its own.
    for (a, b) in [("", &*body), (&*params.join(","), "")] {
        let part = format!("({keyword} anonymous({a}\n) {{\n{b}\n}})");
        crate::parser::parse_function(&part).map_err(|e| vm.syntax_error(&e.message))?;
    }
    let text = format!("({keyword} anonymous({}\n) {{\n{body}\n}})", params.join(","));
    let source = Source::new("anonymous", &text);
    let code = crate::parser::parse_function(&text).and_then(|f| crate::compiler::compile_function(&f, source));
    let code = code.map_err(|e| vm.syntax_error(&e.message))?;
    let f = vm.run_code(&code)?;
    if let (Value::Obj(o), Some(n)) = (&f, c.new_target.filter(|n| *n != c.callee)) {
        let default = match vm.heap.proto(*o) {
            Some(p) if p == vm.proto(Proto::GeneratorFunction) => Proto::GeneratorFunction,
            Some(p) if p == vm.proto(Proto::AsyncGeneratorFunction) => Proto::AsyncGeneratorFunction,
            Some(p) if p == vm.proto(Proto::AsyncFunction) => Proto::AsyncFunction,
            _ => Proto::Function,
        };
        let p = vm.proto_from(n, default)?;
        vm.heap.set_proto(*o, Some(p));
    }
    Ok(f)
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
    let length = if vm.get_own(target, k::LENGTH)?.is_some() { vm.get(target, k::LENGTH)? } else { Value::Undefined };
    let length =
        if let Value::Num(n) = length { (crate::convert::to_integer(n) - args.len() as f64).max(0.0) } else { 0.0 };
    let name = match vm.get(target, k::NAME)? {
        Value::Str(s) => s,
        _ => Str::default(),
    };
    let bound = Bound { target, this: vm.arg(c, 0), args };
    let proto = vm.get_proto(target)?;
    let f = vm.alloc(proto, Kind::Bound(Box::new(bound)));
    vm.heap.put(f, k::LENGTH, Value::Num(length), Flags::CONFIGURABLE);
    let name = Str::latin(*b"bound ").concat(&name);
    vm.heap.put(f, k::NAME, Value::Str(name), Flags::CONFIGURABLE);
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
        // What the embedding program brings along is built in for the page.
        if vm.platform.as_ref().is_some_and(|p| std::sync::Arc::ptr_eq(p, &code.source)) {
            let name = vm.name_of(f);
            return Ok(native_text(vm, &name.to_text()));
        }
        let range = code.range.0 as usize..code.range.1 as usize;
        let text = code.source.around(range.start, range.end);
        return Ok(Value::Str(Str::from_source(text.get(range).unwrap_or_default())));
    }
    let name = match vm.heap.find(f, k::NAME).map(|s| s.value) {
        Some(Value::Str(s)) => s.to_text(),
        _ => String::new(),
    };
    Ok(native_text(vm, &name))
}

fn native_text(vm: &mut Vm, name: &str) -> Value {
    // Only what could stand in a program.
    let word = name.trim_start_matches("get ").trim_start_matches("set ");
    let inner = word.strip_prefix("[Symbol.").and_then(|w| w.strip_suffix(']')).unwrap_or(word);
    let is_word = inner.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        && !inner.starts_with(|c: char| c.is_ascii_digit());
    let name = if is_word { name } else { "" };
    vm.text(format!("function {name}() {{ [native code] }}"))
}

fn has_instance(vm: &mut Vm, c: Call) -> Res {
    let (f, v) = (vm.this(c), vm.arg(c, 0));
    if !vm.is_callable(&f) {
        return Ok(Value::Bool(false));
    }
    let Value::Obj(f) = f else { return Ok(Value::Bool(false)) };
    vm.has_instance(&v, f).map(Value::Bool)
}
