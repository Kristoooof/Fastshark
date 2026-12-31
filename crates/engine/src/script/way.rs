//! WebTransport for scripts, see `way.js`.

use super::host::{buffer, bytes_of, num, number};
use super::nodes::{arg_text, text_value};
use super::{Msg, world};
use crate::rules::What;
use crate::socket::{Action, Connect, Event, Listener};
use crate::transport::{Deed, News, Way};
use fastshark_js::code::Code;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use url::Url;

fn kit(vm: &mut Vm, _: Call) -> Res {
    static CODE: OnceLock<Option<Arc<Code>>> = OnceLock::new();
    super::host::kit(vm, "way", include_str!("way.js"), &CODE)
}

/// `(address, protocols, hashes)`: the number of the connection.
fn way(vm: &mut Vm, c: Call) -> Res {
    let Ok(url) = Url::parse(&arg_text(vm, c, 0)?) else { return Err(vm.type_error("Invalid URL")) };
    let (names, hashes) = (vm.arg(c, 1), vm.arg(c, 2));
    let protocols = vm.array_items(&names).iter().map(|v| vm.display(v)).collect();
    let hashes = vm.array_items(&hashes).iter().filter_map(|v| bytes_of(vm, v)).collect();
    let w = world(vm);
    let id = w.id();
    let inbox = Mutex::new(w.inbox.clone());
    let tell = move |e| {
        let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Way(id, e));
    };
    if !w.page.rules.allows(What::Connect, &url) {
        w.barred.insert(id);
        tell(Event::Closed { code: 1006, reason: "Content Security Policy".into(), clean: false });
        return Ok(num(id as f64));
    }
    let on = Listener { tell: Box::new(tell), waiting: Box::new(|| 0) };
    let connect = Connect { url, page: w.url.clone(), protocols, way: Some(Way { hashes }) };
    let line = w.engine.net.connect(connect, &w.page.site.partition, on);
    w.sockets.insert(id, line);
    Ok(num(id as f64))
}

/// `(connection, what, stream or number, …)`
fn step(vm: &mut Vm, c: Call) -> Res {
    let (id, kind, n) = (number(vm, c, 0)? as u64, arg_text(vm, c, 1)?, number(vm, c, 2)?);
    let stream = n as u64;
    let (a, b) = (vm.arg(c, 3), vm.arg(c, 4));
    let data = |vm: &Vm, v: &Value| bytes_of(vm, v).unwrap_or_default();
    let code = |v: &Value| if let Value::Num(n) = v { *n as u32 } else { 0 };
    let s = match kind.as_str() {
        "open" => Deed::Open { stream, both: matches!(a, Value::Bool(true)), order: order(&b) },
        "order" => Deed::Order(stream, order(&a)),
        "write" => Deed::Write { stream, data: data(vm, &a), last: matches!(b, Value::Bool(true)) },
        "want" => Deed::Want(stream),
        "reset" => Deed::Reset(stream, code(&a)),
        "stop" => Deed::Stop(stream, code(&a)),
        "packet" => Deed::Packet(data(vm, &a)),
        "export" => {
            let length = vm.arg(c, 5);
            Deed::Export { number: stream, label: data(vm, &a), context: data(vm, &b), length: code(&length) }
        }
        _ => Deed::Close(n as u32, String::from_utf8_lossy(&data(vm, &a)).into_owned()),
    };
    if let Some(l) = world(vm).sockets.get(&id) {
        l.act(Action::Deed(s));
    }
    Ok(Value::Undefined)
}

fn order(v: &Value) -> i32 {
    if let Value::Num(n) = v { *n as i32 } else { 0 }
}

pub fn event(vm: &mut Vm, id: u64, e: Event) {
    if !world(vm).sockets.contains_key(&id) && !world(vm).barred.remove(&id) {
        return;
    }
    vm.enter(|vm| {
        let n = |n: u64| num(n as f64);
        let (kind, args) = match e {
            Event::Closed { reason, .. } => ("failed", vec![n(0), text_value(&reason)]),
            Event::News(e) => match e {
                News::Ready(most, protocol, said) => {
                    let said = said.iter().map(|(k, v)| vm.new_array(vec![text_value(k), text_value(v)]));
                    let said: Vec<Value> = said.map(Value::Obj).collect();
                    let said = Value::Obj(vm.new_array(said));
                    ("ready", vec![n(most.into()), text_value(&protocol), said])
                }
                News::Opened(s) => ("opened", vec![n(s)]),
                News::Came(s, both) => ("came", vec![n(s), Value::Bool(both)]),
                News::Wrote(s) => ("wrote", vec![n(s)]),
                News::Data { stream, data, last } => ("data", vec![n(stream), buffer(vm, data), Value::Bool(last)]),
                News::Reset(s, code) => ("reset", vec![n(s), n(code.into())]),
                News::Stopped(s, code) => ("stopped", vec![n(s), n(code.into())]),
                News::Packet(data) => ("packet", vec![n(0), buffer(vm, data)]),
                News::Draining => ("draining", vec![n(0)]),
                News::Exported(s, data) => ("exported", vec![n(s), buffer(vm, data)]),
                News::Closed(code, reason) => ("closed", vec![n(code.into()), text_value(&reason)]),
            },
            _ => return,
        };
        if matches!(kind, "closed" | "failed") {
            world(vm).sockets.remove(&id);
        }
        let args: Vec<Value> = [n(id), text_value(kind)].into_iter().chain(args).collect();
        if let Err(e) = super::hook(vm, "wayEvent", &args) {
            super::report(vm, e);
        }
    });
}

pub const NATIVES: &[(&str, u32, Native)] = &[("wayKit", 0, kit), ("way", 3, way), ("wayStep", 6, step)];
