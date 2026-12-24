//! Runs scripts from the command line: `js [--parse] file…`

use fastshark_js::code::Source;
use fastshark_js::value::Value;
use fastshark_js::vm::Vm;
use std::time::Instant;

#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn print(vm: &mut Vm, c: fastshark_js::vm::Call) -> Result<Value, Value> {
    let words: Vec<String> = vm.args(c).iter().map(|v| vm.display(v)).collect();
    println!("{}", words.join(" "));
    Ok(Value::Undefined)
}

fn now(_: &mut Vm, _: fastshark_js::vm::Call) -> Result<Value, Value> {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    Ok(Value::Num(START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0))
}

fn run() -> bool {
    let (mut only_parse, mut ok) = (false, true);
    let mut vm = Vm::new();
    vm.limits.time = std::time::Duration::from_secs(15);
    vm.set_global_value("window", Value::Obj(vm.global));
    vm.enter(|vm| {
        let global = vm.global;
        vm.method(global, "print", 1, print);
        let console = vm.plain_object();
        for name in ["log", "warn", "error", "info", "debug"] {
            vm.method(console, name, 1, print);
        }
        vm.set_global_value("console", Value::Obj(console));
        let performance = vm.plain_object();
        vm.method(performance, "now", 0, now);
        vm.set_global_value("performance", Value::Obj(performance));
    });
    for path in std::env::args().skip(1) {
        if path == "--parse" {
            only_parse = true;
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&path) else {
            println!("{path}: cannot be read");
            continue;
        };
        let name = path.rsplit('/').next().unwrap_or_default().to_string();
        let start = Instant::now();
        let module = path.ends_with(".mjs") || path.contains(".module.") || path.contains("esm");
        let source = Source::new(&name, &src);
        let code = vm.enter(|vm| vm.compile(&source, module));
        let time = start.elapsed();
        let result = match code {
            Ok(c) if only_parse => {
                println!("{name}: {} KB in {time:.1?}, code {} KB", src.len() / 1024, c.memory() / 1024);
                Ok(Value::Undefined)
            }
            Ok(c) => vm.enter(|vm| {
                if !module {
                    return vm.run_code(&c);
                }
                let (m, _) = vm.add_module_code(&name, &c)?;
                vm.run_module(m).map(|_| Value::Undefined)
            }),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            ok = false;
            let stack = match &e {
                Value::Obj(o) => vm.heap.find(*o, fastshark_js::realm::k::STACK).map(|s| vm.display(&s.value)),
                _ => None,
            };
            println!("{name}: {}", stack.unwrap_or_else(|| vm.display(&e)));
        }
        for e in vm.take_rejected() {
            println!("{name}: unhandled rejection: {}", vm.display(&e));
        }
        if !only_parse {
            eprintln!("{name}: {:.1?}, {} objects", start.elapsed(), vm.heap.object_count());
        }
    }
    ok
}

fn main() -> std::process::ExitCode {
    let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(run).expect("thread");
    if thread.join().expect("no crash") { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE }
}
