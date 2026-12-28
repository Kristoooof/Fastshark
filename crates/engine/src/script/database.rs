//! What IndexedDB needs from Rust. The prelude has the objects, their events
//! and the rules; the tables are in [`crate::database`].

use super::nodes::{arg_text, exception, text_value};
use super::{Msg, World, host, world};
use crate::database::{Failure, Found, Happened, IndexInfo, Key, Mode, Origin, Outcome, Range, Tell};

use fastshark_js::object::{Kind, Native, Res};
use fastshark_js::realm::Proto;
use fastshark_js::value::{Str, Value};
use fastshark_js::vm::{Call, Vm};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const NOTHING: Res = Ok(Value::Undefined);
const MAX_DEPTH: u32 = 500;

// ---- Keys as bytes ----
//
// Numbers, dates, texts, bytes and lists, in this order. Everything ends in a
// way that puts shorter ones first.

const END: u8 = 0;
const NUMBER: u8 = 0x10;
const DATE: u8 = 0x20;
const TEXT: u8 = 0x30;
const BINARY: u8 = 0x40;
const LIST: u8 = 0x50;

/// Returns false for values that cannot be keys.
fn write_key(vm: &Vm, v: &Value, out: &mut Vec<u8>, depth: u32) -> bool {
    let number = |out: &mut Vec<u8>, n: f64| {
        // -0 is 0. Negative ones have all bits turned over.
        let bits = (n + 0.0).to_bits();
        let ordered = if bits >> 63 == 1 { !bits } else { bits | 1 << 63 };
        out.extend(ordered.to_be_bytes());
    };
    match v {
        Value::Num(n) if !n.is_nan() => {
            out.push(NUMBER);
            number(out, *n);
        }
        Value::Str(s) => {
            out.push(TEXT);
            for u in s.units() {
                match u {
                    0 | 1 => out.extend([0, 1, 0, u as u8]),
                    u => out.extend(u16::to_be_bytes(u)),
                }
            }
            out.extend([END, END]);
        }
        Value::Obj(o) => {
            if let Some(b) = host::bytes_of(vm, v) {
                out.push(BINARY);
                for b in b {
                    if b == 0 { out.extend([0, 1]) } else { out.push(b) }
                }
                out.extend([END, END]);
                return true;
            }
            match vm.heap.kind(*o) {
                Kind::Date(t) if !t.is_nan() => {
                    out.push(DATE);
                    number(out, *t);
                }
                Kind::Array(items) if depth < MAX_DEPTH => {
                    out.push(LIST);
                    if !items.iter().all(|i| write_key(vm, i, out, depth + 1)) {
                        return false;
                    }
                    out.push(END);
                }
                _ => return false,
            }
        }
        _ => return false,
    }
    true
}

fn read_key(vm: &mut Vm, b: &mut &[u8], depth: u32) -> Option<Value> {
    let (kind, rest) = b.split_first()?;
    *b = rest;
    match *kind {
        NUMBER | DATE => {
            let bits = u64::from_be_bytes(*b.first_chunk::<8>()?);
            *b = &b[8..];
            let n = f64::from_bits(if bits >> 63 == 1 { bits & !(1 << 63) } else { !bits });
            let n = if n.is_nan() { f64::NAN } else { n };
            Some(if *kind == NUMBER { Value::Num(n) } else { Value::Obj(vm.new_object(Proto::Date, Kind::Date(n))) })
        }
        TEXT => {
            let mut units = Vec::new();
            loop {
                let u = u16::from_be_bytes(*b.first_chunk::<2>()?);
                *b = &b[2..];
                match u {
                    0 => return Some(Value::Str(Str::from_units(&units))),
                    1 => {
                        units.push(u16::from_be_bytes(*b.first_chunk::<2>()?));
                        *b = &b[2..];
                    }
                    u => units.push(u),
                }
            }
        }
        BINARY => {
            let mut out = Vec::new();
            loop {
                let (x, rest) = b.split_first()?;
                *b = rest;
                if *x != 0 {
                    out.push(*x);
                    continue;
                }
                let (y, rest) = b.split_first()?;
                *b = rest;
                if *y == 0 {
                    return Some(Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(out.into()))));
                }
                out.push(0);
            }
        }
        LIST if depth < MAX_DEPTH + 1 => {
            let mut items = Vec::new();
            while *b.first()? != END {
                items.push(read_key(vm, b, depth + 1)?);
            }
            *b = &b[1..];
            Some(Value::Obj(vm.new_array(items)))
        }
        _ => None,
    }
}

// ---- Arguments and results ----

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    if let Value::Num(n) = vm.arg(c, i) { n } else { 0.0 }
}

fn id(vm: &Vm, c: Call, i: usize) -> u64 {
    number(vm, c, i) as u64
}

fn num(id: u64) -> Value {
    Value::Num(id as f64)
}

fn key(vm: &Vm, v: &Value) -> Key {
    host::bytes_of(vm, v).unwrap_or_default().into()
}

fn buffer(vm: &mut Vm, b: &[u8]) -> Value {
    Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(b.to_vec().into())))
}

/// `[from, without it, to, without it]`
fn range(vm: &Vm, v: &Value) -> Range {
    let parts = vm.array_items(v);
    let limit = |i: usize| {
        let k = parts.get(i).filter(|k| !k.is_nullish())?;
        Some((key(vm, k), parts.get(i + 1).is_some_and(Value::truthy)))
    };
    Range { from: limit(0), to: limit(2) }
}

fn check<T>(vm: &mut Vm, r: Outcome<T>) -> Res<T> {
    r.map_err(|f| {
        let (name, why) = match f {
            Failure::Gone => ("TransactionInactiveError", "The transaction has finished."),
            Failure::NoStore => ("InvalidStateError", "The object store or index has been deleted."),
            Failure::Constraint => ("ConstraintError", "Key already exists in the object store."),
            Failure::Quota => ("QuotaExceededError", "The data could not be written."),
        };
        exception(vm, name, why)
    })
}

/// The databases of the page, and the name in the first argument.
fn place(vm: &mut Vm, c: Call) -> Res<(Arc<Origin>, String)> {
    let name = arg_text(vm, c, 0)?;
    Ok((world(vm).databases(), name))
}

impl World {
    fn databases(&mut self) -> Arc<Origin> {
        let origin = host::storage_origin(&self.url);
        let depot = &self.engine.depot;
        self.tables.get_or_insert_with(|| Origin::of(&origin, depot)).clone()
    }

    fn tell(&self) -> Tell {
        let inbox = Mutex::new(self.inbox.clone());
        let f = move |h| {
            let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Database(h));
        };
        Tell { owner: self.number, f: Arc::new(f) }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // Others must not wait for a page that is gone.
        if let Some(t) = &self.tables {
            t.leave(self.number);
        }
        self.engine.services.leave(&self.engine, self.number, &self.url);
    }
}

/// Arguments for the hook `dbEvent`.
pub fn arguments(h: Happened) -> Vec<Value> {
    let maybe = |v: Option<f64>| v.map_or(Value::Null, Value::Num);
    let (kind, list) = match h {
        Happened::Opened { request, connection, version, upgrade } => {
            let (old, t) = upgrade.map_or((Value::Null, Value::Null), |(v, t)| (Value::Num(v), num(t)));
            ("opened", vec![num(request), num(connection), Value::Num(version), old, t])
        }
        Happened::Refused { request, why } => ("refused", vec![num(request), text_value(why)]),
        Happened::Deleted { request, version } => ("deleted", vec![num(request), Value::Num(version)]),
        Happened::Change { connection, from, to } => ("change", vec![num(connection), Value::Num(from), maybe(to)]),
        Happened::Blocked { request, from, to } => ("blocked", vec![num(request), Value::Num(from), maybe(to)]),
        Happened::Started { transaction } => ("started", vec![num(transaction)]),
    };
    std::iter::once(text_value(kind)).chain(list).collect()
}

// ---- Functions ----

/// The bytes of a key, or `null` if it cannot be one.
fn to_key(vm: &mut Vm, c: Call) -> Res {
    let mut out = Vec::new();
    let v = vm.arg(c, 0);
    Ok(if write_key(vm, &v, &mut out, 0) { buffer(vm, &out) } else { Value::Null })
}

fn from_key(vm: &mut Vm, c: Call) -> Res {
    let b = key(vm, &vm.arg(c, 0));
    Ok(read_key(vm, &mut &b[..], 0).unwrap_or_default())
}

fn compare(vm: &mut Vm, c: Call) -> Res {
    let (a, b) = (key(vm, &vm.arg(c, 0)), key(vm, &vm.arg(c, 1)));
    Ok(Value::Num(f64::from(a.cmp(&b) as i8)))
}

fn names(vm: &mut Vm, _: Call) -> Res {
    let all = world(vm).databases().databases();
    let mut out = Vec::new();
    for (n, v) in all {
        let pair = vec![text_value(&n), Value::Num(v)];
        out.push(Value::Obj(vm.new_array(pair)));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

/// `(name, version)`: the number of the request.
fn open(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let version = if let Value::Num(v) = vm.arg(c, 1) { Some(v) } else { None };
    let w = world(vm);
    let (id, tell) = (w.id(), w.tell());
    o.open(id, &name, version, tell);
    Ok(num(id))
}

fn delete(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let w = world(vm);
    let (id, tell) = (w.id(), w.tell());
    o.delete(id, &name, tell);
    Ok(num(id))
}

fn close(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    o.close(&name, id(vm, c, 1));
    NOTHING
}

/// `[number, name, path, gives keys, indexes]` for each store.
fn stores(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let mut out = Vec::new();
    for (s, indexes) in o.stores(&name) {
        let mut list = Vec::new();
        for i in indexes {
            let one = vec![
                num(i.id.into()),
                text_value(&i.name),
                text_value(&i.path),
                Value::Bool(i.unique),
                Value::Bool(i.multi),
            ];
            list.push(Value::Obj(vm.new_array(one)));
        }
        let list = Value::Obj(vm.new_array(list));
        let one = vec![num(s.id.into()), text_value(&s.name), text_value(&s.path), Value::Bool(s.auto), list];
        out.push(Value::Obj(vm.new_array(one)));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

/// `(name, connection, stores, writes)`
fn begin(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let scope = vm.array_items(&vm.arg(c, 2)).iter().map(|v| vm.display(v)).collect();
    let mode = if vm.arg(c, 3).truthy() { Mode::Write } else { Mode::Read };
    let tell = world(vm).tell();
    Ok(num(o.begin(&name, id(vm, c, 1), scope, mode, tell)))
}

/// `(name, transaction, keep)`
fn finish(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let r = o.finish(&name, id(vm, c, 1), vm.arg(c, 2).truthy());
    check(vm, r)?;
    NOTHING
}

/// `(name, transaction, what, …)`: changes of the tables themselves.
fn change(vm: &mut Vm, c: Call) -> Res {
    let (o, db) = place(vm, c)?;
    let (t, what) = (id(vm, c, 1), arg_text(vm, c, 2)?);
    let n = |i: usize| number(vm, c, i) as u32;
    let (a, b) = (n(3), n(4));
    let r = match what.as_str() {
        "addStore" => {
            let (name, path) = (arg_text(vm, c, 3)?, arg_text(vm, c, 4)?);
            o.add_store(&db, t, &name, &path, vm.arg(c, 5).truthy()).map(Some)
        }
        "dropStore" => o.drop_store(&db, t, a).map(|()| None),
        "renameStore" => o.rename_store(&db, t, a, &arg_text(vm, c, 4)?).map(|()| None),
        "addIndex" => {
            let (name, path) = (arg_text(vm, c, 4)?, arg_text(vm, c, 5)?);
            let (unique, multi) = (vm.arg(c, 6).truthy(), vm.arg(c, 7).truthy());
            o.add_index(&db, t, a, IndexInfo { id: 0, name, path, unique, multi }).map(Some)
        }
        "dropIndex" => o.drop_index(&db, t, a, b).map(|()| None),
        _ => o.rename_index(&db, t, a, b, &arg_text(vm, c, 5)?).map(|()| None),
    };
    Ok(check(vm, r)?.map_or(Value::Undefined, |id| num(id.into())))
}

/// `(name, transaction, store, number that was used)`
fn next_key(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let used = if let Value::Num(n) = vm.arg(c, 3) { Some(n) } else { None };
    let r = o.next_key(&name, id(vm, c, 1), number(vm, c, 2) as u32, used);
    check(vm, r).map(Value::Num)
}

/// `(name, transaction, store, key, value, [index, key, …], only new ones)`
fn put(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let (k, v) = (key(vm, &vm.arg(c, 3)), host::bytes_of(vm, &vm.arg(c, 4)).unwrap_or_default());
    let list = vm.array_items(&vm.arg(c, 5));
    let pair = |p: &[Value; 2]| (if let Value::Num(n) = p[0] { n as u32 } else { 0 }, key(vm, &p[1]));
    let indexed = list.as_chunks::<2>().0.iter().map(pair).collect();
    let store = number(vm, c, 2) as u32;
    let r = o.put(&name, id(vm, c, 1), store, (k, v), indexed, vm.arg(c, 6).truthy());
    check(vm, r)?;
    NOTHING
}

/// `(name, transaction, store, index, key, keys in the index)`
fn fill(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let keys = vm.array_items(&vm.arg(c, 5)).iter().map(|k| key(vm, k)).collect();
    let (store, index) = (number(vm, c, 2) as u32, number(vm, c, 3) as u32);
    let r = o.fill_index(&name, id(vm, c, 1), store, index, &key(vm, &vm.arg(c, 4)), keys);
    check(vm, r)?;
    NOTHING
}

/// `(name, transaction, store, range)`
fn remove(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let r = o.remove(&name, id(vm, c, 1), number(vm, c, 2) as u32, &range(vm, &vm.arg(c, 3)));
    check(vm, r)?;
    NOTHING
}

fn index_of(vm: &Vm, c: Call) -> (u32, Option<u32>) {
    let index = if let Value::Num(n) = vm.arg(c, 3) { Some(n as u32) } else { None };
    (number(vm, c, 2) as u32, index)
}

/// `(name, transaction, store, index, range, after key, after primary key,
/// backwards, only different ones, how many)`: `[key, primary key, …]`
fn find(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let after = vm.arg(c, 5).as_obj().map(|_| Found { key: key(vm, &vm.arg(c, 5)), primary: key(vm, &vm.arg(c, 6)) });
    let how = (vm.arg(c, 7).truthy(), vm.arg(c, 8).truthy());
    let count = number(vm, c, 9);
    let count = if count >= 1.0 { count as usize } else { usize::MAX };
    let r = range(vm, &vm.arg(c, 4));
    let r = o.find(&name, id(vm, c, 1), index_of(vm, c), &r, after.as_ref(), how, count);
    let all = check(vm, r)?;
    let mut out = Vec::with_capacity(all.len() * 2);
    for f in all {
        out.push(buffer(vm, &f.key));
        out.push(buffer(vm, &f.primary));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn count(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let r = o.count(&name, id(vm, c, 1), index_of(vm, c), &range(vm, &vm.arg(c, 4)));
    Ok(num(check(vm, r)? as u64))
}

/// `(name, transaction, store, key)`: the bytes of the value.
fn get(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let r = o.get(&name, id(vm, c, 1), number(vm, c, 2) as u32, &key(vm, &vm.arg(c, 3)));
    Ok(match check(vm, r)? {
        Some(b) => buffer(vm, &b),
        None => Value::Undefined,
    })
}

/// `(name, transaction, store, keys)`: the bytes of all values.
fn get_all(vm: &mut Vm, c: Call) -> Res {
    let (o, name) = place(vm, c)?;
    let keys: Vec<Key> = vm.array_items(&vm.arg(c, 3)).iter().map(|k| key(vm, k)).collect();
    let r = o.get_all(&name, id(vm, c, 1), number(vm, c, 2) as u32, &keys);
    let mut out = Vec::new();
    for v in check(vm, r)? {
        out.push(v.map_or(Value::Undefined, |b| buffer(vm, &b)));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

// ---- Files of a site ----

/// Site and origin, and the number of the file there.
type FileKey = ([String; 2], u64);

/// A file that somebody works on, by its site, origin and number, and whether
/// nobody else may. It ends with the page.
#[derive(PartialEq)]
pub struct Held {
    key: FileKey,
    alone: bool,
}

/// All of the process. A site is never in two of them.
fn all_held() -> MutexGuard<'static, Vec<(FileKey, bool)>> {
    static ALL: Mutex<Vec<(FileKey, bool)>> = Mutex::new(Vec::new());
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut all = all_held();
        if let Some(i) = all.iter().position(|h| h.0 == self.key && h.1 == self.alone) {
            all.swap_remove(i);
        }
    }
}

fn held(vm: &mut Vm, c: Call) -> Held {
    let id = if let Value::Num(n) = vm.arg(c, 0) { n as u64 } else { 0 };
    let w = world(vm);
    let site = [w.page.site.partition.to_string(), w.url.origin().ascii_serialization()];
    Held { key: (site, id), alone: vm.arg(c, 1).truthy() }
}

/// `(number, alone)`: whether the page got it.
fn file_lock(vm: &mut Vm, c: Call) -> Res {
    let new = std::mem::ManuallyDrop::new(held(vm, c));
    let mut all = all_held();
    let is_free = !all.iter().any(|h| h.0 == new.key && (h.1 || new.alone));
    if is_free {
        all.push((new.key.clone(), new.alone));
        drop(all);
        world(vm).held_files.push(std::mem::ManuallyDrop::into_inner(new));
    }
    Ok(Value::Bool(is_free))
}

fn file_unlock(vm: &mut Vm, c: Call) -> Res {
    let old = std::mem::ManuallyDrop::new(held(vm, c));
    let list = &mut world(vm).held_files;
    if let Some(i) = list.iter().position(|h| *h == *old) {
        list.swap_remove(i);
    }
    NOTHING
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("fileLock", 2, file_lock),
    ("fileUnlock", 2, file_unlock),
    ("dbKey", 1, to_key),
    ("dbUnkey", 1, from_key),
    ("dbCompare", 2, compare),
    ("dbNames", 0, names),
    ("dbOpen", 2, open),
    ("dbDelete", 1, delete),
    ("dbClose", 2, close),
    ("dbStores", 1, stores),
    ("dbBegin", 4, begin),
    ("dbFinish", 3, finish),
    ("dbChange", 8, change),
    ("dbNextKey", 4, next_key),
    ("dbPut", 7, put),
    ("dbFill", 6, fill),
    ("dbRemove", 4, remove),
    ("dbFind", 10, find),
    ("dbCount", 5, count),
    ("dbGet", 4, get),
    ("dbGetAll", 4, get_all),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_have_the_order_of_the_keys() {
        let mut vm = Vm::new();
        let date = |vm: &mut Vm, t: f64| Value::Obj(vm.new_object(Proto::Date, Kind::Date(t)));
        let list = |vm: &mut Vm, v: Vec<Value>| Value::Obj(vm.new_array(v));
        let mut all = vec![
            Value::Num(f64::NEG_INFINITY),
            Value::Num(-2.5),
            Value::Num(-1.0),
            Value::Num(0.0),
            Value::Num(1e-300),
            Value::Num(3.0),
            Value::Num(f64::INFINITY),
        ];
        all.extend([date(&mut vm, -5.0), date(&mut vm, 7.0)]);
        all.extend(["", "\0", "\0a", "\u{1}", "a", "a\0", "ab", "b", "é", "ű"].map(text_value));
        for b in [&b""[..], &[0], &[0, 0], &[0, 1], &[1]] {
            all.push(buffer(&mut vm, b));
        }
        for v in [vec![], vec![Value::Num(1.0)], vec![Value::Num(1.0), Value::Num(0.0)], vec![text_value("a")]] {
            all.push(list(&mut vm, v));
        }
        let bytes: Vec<Vec<u8>> = all
            .iter()
            .map(|v| {
                let mut b = Vec::new();
                assert!(write_key(&vm, v, &mut b, 0));
                b
            })
            .collect();
        assert!(bytes.is_sorted_by(|a, b| a < b), "{bytes:?}");
        for b in &bytes {
            let v = read_key(&mut vm, &mut &b[..], 0).expect("readable");
            let mut again = Vec::new();
            assert!(write_key(&vm, &v, &mut again, 0));
            assert_eq!(*b, again);
            for i in 0..b.len() {
                let _ = read_key(&mut vm, &mut &b[..i], 0);
            }
        }
        assert!(!write_key(&vm, &Value::Num(f64::NAN), &mut Vec::new(), 0));
        assert!(read_key(&mut vm, &mut &[LIST; 100_000][..], 0).is_none());
    }
}
