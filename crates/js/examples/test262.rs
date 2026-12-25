//! Runs the official tests of the language: `test262 FOLDER [PART OF THE NAME…]`
//!
//! `FOLDER` is a checkout of github.com/tc39/test262. Prints the tests that
//! fail and a summary for each folder. Tests of proposals are left out unless
//! `--proposals` is given, and `--intl` adds those of the other standard.

use fastshark_js::code::Source;
use fastshark_js::object::{Kind, PromiseState};
use fastshark_js::realm::Proto;
use fastshark_js::typed::Shared;
use fastshark_js::value::{Obj, Value};
use fastshark_js::vm::{Call, Vm};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Default, Debug)]
struct Meta {
    flags: Vec<String>,
    includes: Vec<String>,
    features: Vec<String>,
    /// Phase and type of the expected error.
    negative: Option<(String, String)>,
}

impl Meta {
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }
}

/// Only as much of YAML as the tests use.
fn meta(src: &str) -> Meta {
    let mut m = Meta::default();
    let Some(text) = src.split_once("/*---").and_then(|s| s.1.split_once("---*/")).map(|s| s.0) else { return m };
    let mut key = "";
    let (mut phase, mut kind) = (String::new(), String::new());
    for line in text.split(['\n', '\r']) {
        let inner = line.trim();
        if !line.starts_with([' ', '\t', '-']) && !inner.is_empty() {
            key = line.split(':').next().unwrap_or_default().trim();
        }
        let list = match key {
            "flags" => &mut m.flags,
            "includes" => &mut m.includes,
            "features" => &mut m.features,
            "negative" => {
                if let Some(v) = inner.strip_prefix("phase:") {
                    phase = v.trim().into();
                }
                if let Some(v) = inner.strip_prefix("type:") {
                    kind = v.trim().into();
                }
                continue;
            }
            _ => continue,
        };
        let items = inner.split_once(':').filter(|(k, _)| *k == key).map_or(inner, |(_, v)| v.trim());
        let items = items.trim_start_matches(['[', '-']).trim_end_matches(']');
        list.extend(items.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
    }
    if !kind.is_empty() {
        m.negative = Some((phase, kind));
    }
    m
}

// ---- One test ----

/// What the program under test may reach.
struct Host {
    folder: PathBuf,
    printed: Vec<String>,
    agents: Arc<Agents>,
    /// Where messages for this agent arrive, unless it is the first one.
    inbox: Option<Receiver<Message>>,
}

type Message = (Arc<Shared>, Value2);

/// What everybody can read: a number or a big integer.
type Value2 = Option<f64>;

/// The other threads of a test, and what they have said.
#[derive(Default)]
struct Agents {
    outboxes: Mutex<Vec<Sender<Message>>>,
    reports: Mutex<VecDeque<String>>,
}

fn first(vm: &Vm, c: Call) -> Value {
    vm.args(c).first().cloned().unwrap_or(Value::Undefined)
}

fn agent_start(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    let v = first(vm, c);
    let text = vm.to_str(&v)?.to_text();
    let (tx, rx) = channel();
    let agents = host(vm).agents.clone();
    agents.outboxes.lock().expect("lock").push(tx);
    let folder = host(vm).folder.clone();
    let work = move || {
        let mut vm = new_vm(&folder, agents, Some(rx));
        if let Err(e) = vm.enter(|vm| vm.run_script("agent", &text)) {
            eprintln!("agent: {}", vm.enter(|vm| vm.display(&e)));
        }
        let until = Instant::now() + Duration::from_secs(8);
        // Twice, since what ends may start another one.
        while (vm.enter(|vm| vm.poll_waits()) || vm.enter(|vm| vm.poll_waits())) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let _ = std::thread::Builder::new().stack_size(16 << 20).spawn(work);
    Ok(Value::Undefined)
}

fn agent_broadcast(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    if let Value::Obj(o) = first(vm, c)
        && let Kind::Shared(s) = vm.heap.kind(o)
    {
        let s = s.clone();
        let n = vm.args(c).get(1).and_then(|v| if let Value::Num(n) = v { Some(*n) } else { None });
        host(vm).agents.outboxes.lock().expect("lock").iter().for_each(|b| drop(b.send((s.clone(), n))));
    }
    Ok(Value::Undefined)
}

fn agent_receive(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    let f = first(vm, c);
    let Some(inbox) = &host(vm).inbox else { return Ok(Value::Undefined) };
    let Ok((s, n)) = inbox.recv_timeout(Duration::from_secs(8)) else { return Ok(Value::Undefined) };
    let o = vm.new_object(Proto::SharedArrayBuffer, Kind::Shared(s));
    vm.call(&f, Value::Undefined, &[Value::Obj(o), n.map_or(Value::Undefined, Value::Num)])
}

fn agent_report(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    let v = first(vm, c);
    let text = vm.to_str(&v)?.to_text();
    host(vm).agents.reports.lock().expect("lock").push_back(text);
    Ok(Value::Undefined)
}

fn agent_get_report(vm: &mut Vm, _: Call) -> Result<Value, Value> {
    let next = host(vm).agents.reports.lock().expect("lock").pop_front();
    Ok(next.map_or(Value::Null, |s| Value::str(&s)))
}

fn agent_sleep(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    let v = first(vm, c);
    let ms = vm.to_number(&v)?;
    std::thread::sleep(Duration::from_secs_f64(ms.clamp(0.0, 8000.0) / 1000.0));
    Ok(Value::Undefined)
}

fn agent_now(_: &mut Vm, _: Call) -> Result<Value, Value> {
    static START: OnceLock<Instant> = OnceLock::new();
    Ok(Value::Num(START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0))
}

fn host(vm: &mut Vm) -> &mut Host {
    vm.host_of_mut(0).and_then(|h| h.downcast_mut()).expect("host")
}

fn print(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    let text = vm.args(c).first().map(|v| vm.display(v)).unwrap_or_default();
    host(vm).printed.push(text);
    Ok(Value::Undefined)
}

fn eval_script(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    let v = vm.args(c).first().cloned().unwrap_or(Value::Undefined);
    let text = vm.to_str(&v)?.to_text();
    vm.run_script("evalScript", &text)
}

fn detach(vm: &mut Vm, c: Call) -> Result<Value, Value> {
    let v = vm.args(c).first().cloned().unwrap_or(Value::Undefined);
    if let Value::Obj(o) = v {
        vm.detach(o);
    }
    Ok(Value::Null)
}

fn gc(vm: &mut Vm, _: Call) -> Result<Value, Value> {
    vm.collect(&[]);
    Ok(Value::Undefined)
}

fn create_realm(vm: &mut Vm, _: Call) -> Result<Value, Value> {
    let realm = vm.new_realm();
    let o = vm.in_realm(realm, add_tools);
    Ok(Value::Obj(o))
}

/// What the tests expect besides the language.
fn add_tools(vm: &mut Vm) -> fastshark_js::value::Obj {
    let global = vm.global;
    vm.method(global, "print", 1, print);
    let o = vm.plain_object();
    vm.method(o, "evalScript", 1, eval_script);
    vm.method(o, "detachArrayBuffer", 1, detach);
    vm.method(o, "gc", 0, gc);
    vm.method(o, "createRealm", 0, create_realm);
    let key = vm.heap.key("global");
    let _ = vm.set(o, key, Value::Obj(global));
    let key = vm.heap.key("IsHTMLDDA");
    let _ = vm.set(o, key, Value::Num(f64::from_bits(fastshark_js::value::ALL_BITS)));
    let agent = vm.plain_object();
    vm.methods(
        agent,
        &[
            ("start", 1, agent_start),
            ("broadcast", 1, agent_broadcast),
            ("receiveBroadcast", 1, agent_receive),
            ("report", 1, agent_report),
            ("getReport", 0, agent_get_report),
            ("sleep", 1, agent_sleep),
            ("monotonicNow", 0, agent_now),
            ("leaving", 0, |_, _| Ok(Value::Undefined)),
        ],
    );
    let key = vm.heap.key("agent");
    let _ = vm.set(o, key, Value::Obj(agent));
    vm.set_global_value("$262", Value::Obj(o));
    o
}

fn new_vm(folder: &Path, agents: Arc<Agents>, inbox: Option<Receiver<Message>>) -> Vm {
    let mut vm = Vm::new();
    vm.limits.time = Duration::from_secs(10);
    vm.limits.memory = 512 << 20;
    vm.host = Some(Box::new(Host { folder: folder.into(), printed: Vec::new(), agents, inbox }));
    vm.importer = Some(import);
    vm.enter(add_tools);
    vm
}

/// Adds a module with all it needs.
fn load(vm: &mut Vm, name: &str, text: Option<&str>) -> Result<u32, Value> {
    if let Some(m) = vm.find_module(name) {
        return Ok(m);
    }
    let read = match text {
        Some(t) => t.to_string(),
        None => match std::fs::read(host(vm).folder.join(fastshark_js::module::request_parts(name).0)) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(_) => return Err(vm.type_error(&format!("no module {name}"))),
        },
    };
    match fastshark_js::module::request_parts(name).1 {
        Some("json") => return vm.add_json_module(name, &read),
        Some("text") => return Ok(vm.add_value_module(name, Value::str(&read))),
        Some(_) => return Err(vm.syntax_error("unknown import attribute")),
        None => {}
    }
    let (m, needs) = vm.add_module(name, &read)?;
    for n in needs {
        let url = n.trim_start_matches("./").to_string();
        load(vm, &url, None)?;
        vm.modules[m as usize].requests.insert(n.as_str().into(), url);
    }
    Ok(m)
}

fn import(vm: &mut Vm, name: String, _: Option<u32>, promise: Obj) {
    let url = name.trim_start_matches("./").to_string();
    match load(vm, &url, None) {
        Ok(m) => vm.finish_import(m, promise),
        Err(e) => vm.reject_promise(promise, e),
    }
}

fn name_of(vm: &mut Vm, e: &Value) -> String {
    let get = |vm: &mut Vm, v: &Value, name: &str| {
        let key = vm.heap.key(name);
        if let Value::Obj(o) = v { vm.get(*o, key).unwrap_or(Value::Undefined) } else { Value::Undefined }
    };
    vm.enter(|vm| {
        let c = get(vm, e, "constructor");
        let name = get(vm, &c, "name");
        vm.display(&name)
    })
}

fn harness(root: &Path, name: &str) -> Arc<Source> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Source>>>> = OnceLock::new();
    let mut all = ALL.get_or_init(Mutex::default).lock().expect("lock");
    all.entry(name.into())
        .or_insert_with(|| {
            Source::new(name, &std::fs::read_to_string(root.join("harness").join(name)).unwrap_or_default())
        })
        .clone()
}

fn run(root: &Path, path: &str, src: &str, m: &Meta, strict: bool) -> Result<(), String> {
    let file = root.join("test").join(path);
    let mut vm = new_vm(file.parent().unwrap_or(root), Arc::default(), None);
    vm.may_block = !m.has("CanBlockIsFalse");
    let show = |vm: &mut Vm, e: &Value| {
        let text = |vm: &mut Vm, name: &str| {
            let key = vm.heap.key(name);
            let v = if let Value::Obj(o) = e { vm.get(*o, key).ok() } else { None };
            v.map_or(String::new(), |v| vm.display(&v))
        };
        let message = vm.enter(|vm| text(vm, "message"));
        let shown = vm.enter(|vm| vm.display(e));
        if shown == "[object]" { format!("Test262Error: {message}") } else { shown }
    };
    if !m.has("raw") {
        let mut all = vec!["assert.js", "sta.js"];
        if m.has("async") {
            all.push("doneprintHandle.js");
        }
        all.extend(m.includes.iter().map(String::as_str));
        for name in all {
            let source = harness(root, name);
            let r = vm.enter(|vm| {
                let code = vm.compile(&source, false)?;
                vm.run_code(&code)
            });
            if let Err(e) = r {
                return Err(format!("{name}: {}", show(&mut vm, &e)));
            }
        }
    }
    let text = if strict { format!("\"use strict\";\n{src}") } else { src.to_string() };
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut phase = "parse";
    let result = if m.has("module") {
        let compiled = vm.enter(|vm| vm.compile(&Source::new(&name, &text), true).map(drop));
        compiled.and_then(|()| {
            phase = "resolution";
            let id = vm.enter(|vm| load(vm, &name, Some(&text)))?;
            vm.enter(|vm| vm.link_module(id))?;
            phase = "runtime";
            let done = vm.enter(|vm| vm.run_module(id))?;
            vm.enter(|vm| match done {
                Some(p) => match vm.promise_mut(p) {
                    Some(p) if p.state == PromiseState::Rejected => {
                        p.handled = true;
                        Err(p.value.clone())
                    }
                    _ => Ok(()),
                },
                None => Ok(()),
            })
        })
    } else {
        let source = Source::new(&name, &text);
        vm.enter(|vm| {
            let code = vm.compile(&source, false)?;
            phase = "runtime";
            vm.run_code(&code).map(drop)
        })
    };
    if vm.terminated {
        return Err("too slow".into());
    }
    match (&m.negative, result) {
        (Some((want, kind)), Err(e)) => {
            let got = name_of(&mut vm, &e);
            if got != *kind {
                return Err(format!("{got} instead of {kind}: {}", show(&mut vm, &e)));
            }
            if want != phase {
                return Err(format!("{kind} at {phase} instead of {want}"));
            }
            Ok(())
        }
        (Some((want, kind)), Ok(())) => Err(format!("no {kind} at {want}")),
        (None, Err(e)) => Err(show(&mut vm, &e)),
        (None, Ok(())) if m.has("async") => {
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                let said = host(&mut vm).printed.iter().find(|p| p.starts_with("Test262:Async")).cloned();
                match said {
                    Some(s) if s == "Test262:AsyncTestComplete" => return Ok(()),
                    Some(s) => return Err(s),
                    None if vm.enter(|vm| vm.poll_waits()) && Instant::now() < until => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    None if host(&mut vm).printed.iter().any(|p| p.starts_with("Test262:Async")) => {}
                    None if vm.jobs.is_empty() || Instant::now() > until => return Err("never finished".into()),
                    None => vm.enter(|_| ()),
                }
            }
        }
        (None, Ok(())) => Ok(()),
    }
}

/// Reads names of tests and writes what came out.
fn work(root: &Path) {
    let stdin = std::io::stdin();
    for path in stdin.lock().lines().map_while(Result::ok) {
        let bytes = std::fs::read(root.join("test").join(&path)).unwrap_or_default();
        let src = String::from_utf8_lossy(&bytes).into_owned();
        let m = meta(&src);
        let once = m.has("module") || m.has("raw") || m.has("noStrict");
        let modes: &[bool] = if m.has("onlyStrict") {
            &[true]
        } else if once {
            &[false]
        } else {
            &[false, true]
        };
        let mut result = Ok(());
        for strict in modes {
            result = run(root, &path, &src, &m, *strict)
                .map_err(|e| format!("{}{e}", if *strict { "strict: " } else { "" }));
            if result.is_err() {
                break;
            }
        }
        let line = result.err().map_or("ok".to_string(), |e| e.replace(['\n', '\r'], " ").chars().take(300).collect());
        println!("{line}");
        let _ = std::io::stdout().flush();
    }
}

// ---- All of them ----

fn collect(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(all) = std::fs::read_dir(dir) else { return };
    for e in all.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, root, out);
        } else if p.extension().is_some_and(|x| x == "js") && !p.to_string_lossy().contains("_FIXTURE") {
            out.push(p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Features of proposals: the first part of the list.
fn proposals(root: &Path) -> Vec<String> {
    let all = std::fs::read_to_string(root.join("features.txt")).unwrap_or_default();
    let part = all.split("## Standard language features").next().unwrap_or_default().to_string();
    part.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(args.iter().find(|a| !a.starts_with("--")).expect("folder of test262"));
    if args.iter().any(|a| a == "--work") {
        let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(move || work(&root)).expect("thread");
        let _ = thread.join();
        return;
    }
    let has = |f: &str| args.iter().any(|a| a == f);
    let parts: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).skip(1).collect();
    let (not_yet, tests) = (proposals(&root), root.join("test"));
    let mut all = Vec::new();
    collect(&tests, &tests, &mut all);
    all.sort();
    all.retain(|t| {
        if !parts.is_empty() && !parts.iter().any(|p| t.contains(p.as_str())) {
            return false;
        }
        if t.starts_with("staging") && !has("--staging") || t.starts_with("intl402") && !has("--intl") {
            return false;
        }
        let bytes = std::fs::read(tests.join(t)).unwrap_or_default();
        let m = meta(&String::from_utf8_lossy(&bytes));
        !m.has("CanBlockIsFalse") && (has("--proposals") || !m.features.iter().any(|f| not_yet.contains(f)))
    });
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, String)>> = Mutex::default();
    let program = std::env::current_exe().expect("program");
    let cores = std::thread::available_parallelism().map_or(2, usize::from);
    std::thread::scope(|s| {
        for _ in 0..cores {
            s.spawn(|| {
                loop {
                    // A test that takes the process along only costs itself.
                    let mut child = Command::new(&program)
                        .arg(&root)
                        .arg("--work")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                        .expect("process");
                    let mut to = child.stdin.take().expect("pipe");
                    let mut from = BufReader::new(child.stdout.take().expect("pipe")).lines();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(t) = all.get(i) else {
                            drop(to);
                            let _ = child.wait();
                            return;
                        };
                        let answer = writeln!(to, "{t}").ok().and_then(|()| from.next()).and_then(Result::ok);
                        let crashed = answer.is_none();
                        let line = answer.unwrap_or_else(|| "CRASH".into());
                        results.lock().expect("lock").push((i, line));
                        if crashed {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                    }
                }
            });
        }
    });
    let mut results = results.into_inner().expect("lock");
    results.sort();
    let mut folders: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut good = 0;
    for (i, r) in &results {
        let t = &all[*i];
        let folder = t.split('/').take(3).collect::<Vec<_>>();
        let folder =
            folder[..folder.len().min(3) - usize::from(folder.last().is_some_and(|f| f.ends_with(".js")))].join("/");
        let f = folders.entry(folder).or_default();
        f.1 += 1;
        if r == "ok" {
            f.0 += 1;
            good += 1;
        } else {
            println!("{t}: {r}");
        }
    }
    eprintln!();
    for (name, (ok, count)) in folders.iter().filter(|(_, (ok, n))| ok < n) {
        eprintln!("{:>6} hibás / {count:>5}  {name}", count - ok);
    }
    eprintln!("{good} / {} = {:.2}%", results.len(), good as f64 * 100.0 / results.len().max(1) as f64);
}
