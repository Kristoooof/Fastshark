//! IndexedDB: tables of a page with keys in order.
//!
//! Keys and indexes are in memory, larger values stay in the file. The file is
//! a list of everything that was committed; reading it from the start gives
//! the database again. All threads of a site share this.
//!
//! Keys are bytes in here, made such that comparing the bytes compares the
//! keys (see `script/database.rs`).

use crate::depot::{Depot, FileAnswer, FileCall};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Bound;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

pub type Key = Arc<[u8]>;

/// Values up to this size stay in memory.
const SMALL: usize = 64;
/// Files with more waste than this are written anew when they are opened.
const WASTE: u64 = 1 << 20;
/// How much of a file is read at once.
const CHUNK: u64 = 4 << 20;
/// Uncommitted changes of one transaction.
const MAX_CHANGES: usize = 256 << 20;

#[derive(Clone, Debug)]
enum Place {
    Here(Arc<[u8]>),
    File { at: u64, length: u32 },
}

impl Place {
    fn length(&self) -> usize {
        match self {
            Place::Here(b) => b.len(),
            Place::File { length, .. } => *length as usize,
        }
    }
}

#[derive(Clone, Debug)]
struct Record {
    value: Place,
    /// Keys in each index, by its number.
    indexed: Vec<(u32, Key)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexInfo {
    pub id: u32,
    pub name: String,
    /// As the prelude wrote it down.
    pub path: String,
    pub unique: bool,
    pub multi: bool,
}

#[derive(Clone, Debug)]
struct Index {
    info: IndexInfo,
    entries: BTreeSet<(Key, Key)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoreInfo {
    pub id: u32,
    pub name: String,
    pub path: String,
    pub auto: bool,
}

#[derive(Clone, Debug)]
struct Store {
    info: StoreInfo,
    next_key: f64,
    records: BTreeMap<Key, Record>,
    indexes: Vec<Index>,
}

#[derive(Clone, Debug, Default)]
struct Content {
    version: f64,
    next_id: u32,
    stores: Vec<Store>,
}

/// A committed change, as it is in the file.
#[derive(Clone, Debug, PartialEq)]
enum Change {
    Version(f64),
    AddStore(StoreInfo),
    DropStore(u32),
    RenameStore(u32, String),
    AddIndex(u32, IndexInfo),
    DropIndex(u32, u32),
    RenameIndex(u32, u32, String),
    NextKey(u32, f64),
    Put { store: u32, key: Key, indexed: Vec<(u32, Key)>, value: Vec<u8> },
    Delete(u32, Key),
    Clear(u32),
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend((b.len() as u32).to_le_bytes());
    out.extend(b);
}

struct Reader<'a>(&'a [u8], usize);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.0.get(self.1..self.1.checked_add(n)?)?;
        self.1 += n;
        Some(b)
    }
    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(*self.take(4)?.first_chunk()?))
    }
    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(*self.take(8)?.first_chunk()?))
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
}

impl Change {
    fn write(&self, out: &mut Vec<u8>) {
        let number = |out: &mut Vec<u8>, tag: u8, id: u32| {
            out.push(tag);
            out.extend(id.to_le_bytes());
        };
        match self {
            Change::Version(v) => {
                out.push(1);
                out.extend(v.to_le_bytes());
            }
            Change::AddStore(i) => {
                number(out, 2, i.id);
                put_bytes(out, i.name.as_bytes());
                put_bytes(out, i.path.as_bytes());
                out.push(i.auto.into());
            }
            Change::DropStore(id) => number(out, 3, *id),
            Change::RenameStore(id, name) => {
                number(out, 4, *id);
                put_bytes(out, name.as_bytes());
            }
            Change::AddIndex(store, i) => {
                number(out, 5, *store);
                out.extend(i.id.to_le_bytes());
                put_bytes(out, i.name.as_bytes());
                put_bytes(out, i.path.as_bytes());
                out.extend([u8::from(i.unique), u8::from(i.multi)]);
            }
            Change::DropIndex(store, id) => {
                number(out, 6, *store);
                out.extend(id.to_le_bytes());
            }
            Change::RenameIndex(store, id, name) => {
                number(out, 7, *store);
                out.extend(id.to_le_bytes());
                put_bytes(out, name.as_bytes());
            }
            Change::NextKey(store, n) => {
                number(out, 8, *store);
                out.extend(n.to_le_bytes());
            }
            Change::Put { store, key, indexed, value } => {
                number(out, 9, *store);
                put_bytes(out, key);
                out.extend((indexed.len() as u32).to_le_bytes());
                for (i, k) in indexed {
                    out.extend(i.to_le_bytes());
                    put_bytes(out, k);
                }
                // The value is last, so its place is known.
                put_bytes(out, value);
            }
            Change::Delete(store, key) => {
                number(out, 10, *store);
                put_bytes(out, key);
            }
            Change::Clear(store) => number(out, 11, *store),
        }
    }

    fn read(r: &mut Reader) -> Option<Change> {
        Some(match r.byte()? {
            1 => Change::Version(r.f64()?),
            2 => {
                let (id, name, path) = (r.u32()?, r.text()?, r.text()?);
                Change::AddStore(StoreInfo { id, name, path, auto: r.byte()? != 0 })
            }
            3 => Change::DropStore(r.u32()?),
            4 => Change::RenameStore(r.u32()?, r.text()?),
            5 => {
                let (store, id, name, path) = (r.u32()?, r.u32()?, r.text()?, r.text()?);
                let (unique, multi) = (r.byte()? != 0, r.byte()? != 0);
                Change::AddIndex(store, IndexInfo { id, name, path, unique, multi })
            }
            6 => Change::DropIndex(r.u32()?, r.u32()?),
            7 => Change::RenameIndex(r.u32()?, r.u32()?, r.text()?),
            8 => Change::NextKey(r.u32()?, r.f64()?),
            9 => {
                let (store, key) = (r.u32()?, r.bytes()?.into());
                let n = r.u32()?;
                let mut indexed = Vec::new();
                for _ in 0..n {
                    indexed.push((r.u32()?, r.bytes()?.into()));
                }
                Change::Put { store, key, indexed, value: r.bytes()?.to_vec() }
            }
            10 => Change::Delete(r.u32()?, r.bytes()?.into()),
            11 => Change::Clear(r.u32()?),
            _ => return None,
        })
    }
}

fn checksum(b: &[u8]) -> [u8; 8] {
    *Sha256::digest(b).first_chunk().unwrap_or(&[0; 8])
}

/// Changes that belong together: length, checksum, and then each of them.
fn batch(changes: &[Change]) -> Vec<u8> {
    let mut out = vec![0; 12];
    changes.iter().for_each(|c| c.write(&mut out));
    let n = (out.len() - 12) as u32;
    out[..4].copy_from_slice(&n.to_le_bytes());
    let sum = checksum(&out[12..]);
    out[4..12].copy_from_slice(&sum);
    out
}

impl Store {
    fn index(&mut self, id: u32) -> Option<&mut Index> {
        self.indexes.iter_mut().find(|i| i.info.id == id)
    }

    fn remove(&mut self, key: &Key) -> Option<Record> {
        let old = self.records.remove(key)?;
        for (i, k) in &old.indexed {
            if let Some(x) = self.index(*i) {
                x.entries.remove(&(k.clone(), key.clone()));
            }
        }
        Some(old)
    }

    fn insert(&mut self, key: Key, r: Record) -> Option<Record> {
        let old = self.remove(&key);
        for (i, k) in &r.indexed {
            if let Some(x) = self.index(*i) {
                x.entries.insert((k.clone(), key.clone()));
            }
        }
        self.records.insert(key, r);
        old
    }
}

/// How to take a change back.
enum Undo {
    Record(u32, Key, Option<Record>),
    /// A store as it was before, with its place.
    Store(usize, Box<Store>),
    NewStore(u32),
    StoreInfo(StoreInfo),
    Index(u32, usize, Box<Index>),
    NewIndex(u32, u32),
    IndexInfo(u32, IndexInfo),
    /// A new index was filled: records had fewer keys.
    Indexed(u32, Key, u32),
    NextKey(u32, f64),
    Version(f64),
}

impl Content {
    fn store(&mut self, id: u32) -> Option<&mut Store> {
        self.stores.iter_mut().find(|s| s.info.id == id)
    }

    /// Does one change from the file. `at` is where its value lies.
    fn replay(&mut self, c: Change, at: u64) -> Option<()> {
        match c {
            Change::Version(v) => self.version = v,
            Change::AddStore(info) => {
                self.next_id = self.next_id.max(info.id.checked_add(1)?);
                self.stores.push(Store { info, next_key: 1.0, records: BTreeMap::new(), indexes: Vec::new() });
            }
            Change::DropStore(id) => self.stores.retain(|s| s.info.id != id),
            Change::RenameStore(id, name) => self.store(id)?.info.name = name,
            Change::AddIndex(store, info) => {
                self.next_id = self.next_id.max(info.id.checked_add(1)?);
                self.store(store)?.indexes.push(Index { info, entries: BTreeSet::new() });
            }
            Change::DropIndex(store, id) => {
                let s = self.store(store)?;
                s.indexes.retain(|i| i.info.id != id);
                s.records.values_mut().for_each(|r| r.indexed.retain(|(i, _)| *i != id));
            }
            Change::RenameIndex(store, id, name) => self.store(store)?.index(id)?.info.name = name,
            Change::NextKey(store, n) => self.store(store)?.next_key = n,
            Change::Put { store, key, indexed, value } => {
                let length = value.len() as u32;
                let value = if value.len() <= SMALL { Place::Here(value.into()) } else { Place::File { at, length } };
                self.store(store)?.insert(key, Record { value, indexed });
            }
            Change::Delete(store, key) => drop(self.store(store)?.remove(&key)),
            Change::Clear(store) => {
                let s = self.store(store)?;
                s.records.clear();
                s.indexes.iter_mut().for_each(|i| i.entries.clear());
            }
        }
        Some(())
    }

    /// Reads as much of a batch as makes sense. `start` is its place in the file.
    fn read(&mut self, bytes: &[u8], start: u64) {
        let mut r = Reader(bytes, 0);
        while let Some(c) = Change::read(&mut r) {
            let length = if let Change::Put { value, .. } = &c { value.len() } else { 0 };
            if self.replay(c, start + (r.1 - length) as u64).is_none() {
                return;
            }
        }
    }

    fn undo(&mut self, u: Undo) -> Option<()> {
        match u {
            Undo::Record(store, key, old) => {
                let s = self.store(store)?;
                match old {
                    Some(r) => drop(s.insert(key, r)),
                    None => drop(s.remove(&key)),
                }
            }
            Undo::Store(at, s) => {
                self.stores.retain(|x| x.info.id != s.info.id);
                self.stores.insert(at.min(self.stores.len()), *s);
            }
            Undo::NewStore(id) => self.stores.retain(|s| s.info.id != id),
            Undo::StoreInfo(i) => {
                let id = i.id;
                self.store(id)?.info = i;
            }
            Undo::Index(store, at, x) => {
                let s = self.store(store)?;
                for (k, key) in &x.entries {
                    s.records.get_mut(key)?.indexed.push((x.info.id, k.clone()));
                }
                s.indexes.insert(at.min(s.indexes.len()), *x);
            }
            Undo::NewIndex(store, id) => self.store(store)?.indexes.retain(|i| i.info.id != id),
            Undo::IndexInfo(store, i) => {
                let id = i.id;
                self.store(store)?.index(id)?.info = i;
            }
            Undo::Indexed(store, key, index) => {
                self.store(store)?.records.get_mut(&key)?.indexed.retain(|(i, _)| *i != index);
            }
            Undo::NextKey(store, n) => self.store(store)?.next_key = n,
            Undo::Version(v) => self.version = v,
        }
        Some(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Read,
    Write,
    /// Only one, and only while nothing else has the database open.
    Upgrade,
}

struct Transaction {
    id: u64,
    connection: u64,
    /// Names of stores.
    scope: Vec<String>,
    mode: Mode,
    started: bool,
    changes: Vec<Change>,
    size: usize,
    undo: Vec<Undo>,
    tell: Tell,
}

/// Who hears about it. Threads have a number, by which they can leave.
#[derive(Clone)]
pub struct Tell {
    pub owner: u64,
    pub f: Arc<dyn Fn(Happened) + Send + Sync>,
}

/// What a page hears from its databases.
#[derive(Clone, Debug, PartialEq)]
pub enum Happened {
    /// A request to open: the connection, and the version before if the
    /// database is empty or old, with the transaction for changing that.
    Opened {
        request: u64,
        connection: u64,
        version: f64,
        upgrade: Option<(f64, u64)>,
    },
    /// It is newer than wanted, or cannot be read.
    Refused {
        request: u64,
        why: &'static str,
    },
    Deleted {
        request: u64,
        version: f64,
    },
    /// Somebody wants this connection to end.
    Change {
        connection: u64,
        from: f64,
        to: Option<f64>,
    },
    Blocked {
        request: u64,
        from: f64,
        to: Option<f64>,
    },
    /// A transaction may begin.
    Started {
        transaction: u64,
    },
}

struct Connection {
    id: u64,
    tell: Tell,
}

enum Wish {
    Open(Option<f64>),
    Delete,
}

struct Request {
    id: u64,
    wish: Wish,
    tell: Tell,
    /// The others have been asked to leave.
    asked: bool,
}

#[derive(Default)]
struct Database {
    /// `None` until it is needed.
    content: Option<Content>,
    exists: bool,
    connections: Vec<Connection>,
    requests: VecDeque<Request>,
    transactions: Vec<Transaction>,
    /// Being changed to a new version by this connection.
    upgrading: Option<u64>,
}

/// The databases of one origin in one site process.
pub struct Origin {
    name: String,
    depot: Arc<Depot>,
    all: Mutex<HashMap<String, Database>>,
}

static NEXT: AtomicU64 = AtomicU64::new(1);

fn next() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A range of keys. `None` is no limit; `true` leaves the limit itself out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Range {
    pub from: Option<(Key, bool)>,
    pub to: Option<(Key, bool)>,
}

impl Range {
    pub fn only(k: Key) -> Range {
        Range { from: Some((k.clone(), false)), to: Some((k, false)) }
    }

    fn is_empty(&self) -> bool {
        match (&self.from, &self.to) {
            (Some((a, x)), Some((b, y))) => a > b || a == b && (*x || *y),
            _ => false,
        }
    }

    fn has(&self, k: &Key) -> bool {
        let below = self.from.as_ref().is_some_and(|(f, open)| k < f || *open && k == f);
        let above = self.to.as_ref().is_some_and(|(t, open)| k > t || *open && k == t);
        !below && !above
    }

    fn bounds(&self) -> (Bound<Key>, Bound<Key>) {
        let bound = |b: &Option<(Key, bool)>| match b {
            None => Bound::Unbounded,
            Some((k, true)) => Bound::Excluded(k.clone()),
            Some((k, false)) => Bound::Included(k.clone()),
        };
        (bound(&self.from), bound(&self.to))
    }
}

/// Where something was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// In the store, or in the index.
    pub key: Key,
    pub primary: Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The transaction is over.
    Gone,
    NoStore,
    /// The key is there already.
    Constraint,
    /// No room, or a broken disk.
    Quota,
}

pub type Outcome<T> = Result<T, Failure>;

impl Origin {
    /// The same for all tabs and workers of this process.
    pub fn of(name: &str, depot: &Arc<Depot>) -> Arc<Origin> {
        static ALL: LazyLock<Mutex<Vec<Arc<Origin>>>> = LazyLock::new(Mutex::default);
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(o) = all.iter().find(|o| o.name == name && Arc::ptr_eq(&o.depot, depot)) {
            return o.clone();
        }
        // Those that nobody uses any more only take up room.
        all.retain(|o| Arc::strong_count(o) > 1);
        let o = Arc::new(Origin { name: name.into(), depot: depot.clone(), all: Mutex::default() });
        all.push(o.clone());
        o
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Database>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn load(&self, name: &str) -> Option<(Content, bool)> {
        let FileAnswer::Number(total) = self.depot.call(&self.name, FileCall::Length(name.into())) else { return None };
        let mut c = Content { next_id: 1, ..Default::default() };
        let (mut at, mut buffer) = (0u64, Vec::new());
        while at < total {
            let mut need = 12usize;
            // Read on until a whole batch is there.
            loop {
                if let Some(head) = buffer.first_chunk::<4>() {
                    need = 12 + u32::from_le_bytes(*head) as usize;
                }
                if buffer.len() >= need || at + buffer.len() as u64 >= total {
                    break;
                }
                let from = at + buffer.len() as u64;
                let call = FileCall::Read { name: name.into(), from, length: CHUNK };
                match self.depot.call(&self.name, call) {
                    FileAnswer::Bytes(b) if !b.is_empty() => buffer.extend(b),
                    _ => return None,
                }
            }
            // What comes after an interrupted write is lost, and only that.
            if buffer.len() < need || need < 12 || checksum(&buffer[12..need]) != buffer[4..12] {
                break;
            }
            c.read(&buffer[12..need], at + 12);
            at += need as u64;
            buffer.drain(..need);
        }
        let live: u64 =
            c.stores.iter().flat_map(|s| &s.records).map(|(k, r)| (k.len() + r.value.length() + 32) as u64).sum();
        if total > 2 * live + WASTE || at < total {
            self.rewrite(name, &mut c);
        }
        Some((c, total > 0))
    }

    /// Writes the file anew without what was replaced since.
    fn rewrite(&self, name: &str, c: &mut Content) -> Option<()> {
        let mut out = Vec::new();
        let mut all = vec![Change::Version(c.version)];
        for s in &c.stores {
            let id = s.info.id;
            all.push(Change::AddStore(s.info.clone()));
            all.push(Change::NextKey(id, s.next_key));
            all.extend(s.indexes.iter().map(|i| Change::AddIndex(id, i.info.clone())));
        }
        out.extend(batch(&all));
        for s in &c.stores {
            for (key, r) in &s.records {
                let value = self.value(name, &r.value)?.to_vec();
                let put = Change::Put { store: s.info.id, key: key.clone(), indexed: r.indexed.clone(), value };
                out.extend(batch(&[put]));
                if out.len() > 64 << 20 {
                    // Too much for memory; the waste is the smaller evil.
                    return None;
                }
            }
        }
        let FileAnswer::Number(_) = self.depot.call(&self.name, FileCall::Replace(name.into(), out.clone())) else {
            return None;
        };
        let mut new = Content { next_id: c.next_id, ..Default::default() };
        let mut at = 0;
        while let Some(head) = out.get(at..).and_then(|b| b.first_chunk::<4>()) {
            let n = u32::from_le_bytes(*head) as usize;
            new.read(&out[at + 12..at + 12 + n], at as u64 + 12);
            at += 12 + n;
        }
        *c = new;
        Some(())
    }

    fn value(&self, name: &str, p: &Place) -> Option<Arc<[u8]>> {
        match p {
            Place::Here(b) => Some(b.clone()),
            Place::File { at, length } => {
                let call = FileCall::Read { name: name.into(), from: *at, length: u64::from(*length) };
                match self.depot.call(&self.name, call) {
                    FileAnswer::Bytes(b) if b.len() == *length as usize => Some(b.into()),
                    _ => None,
                }
            }
        }
    }

    // ---- Opening and closing ----

    /// Names and versions.
    pub fn databases(&self) -> Vec<(String, f64)> {
        let mut names = match self.depot.call(&self.name, FileCall::Names) {
            FileAnswer::Names(n) => n,
            _ => Vec::new(),
        };
        names.sort();
        let mut all = self.lock();
        let version = |n: String| {
            let d = all.entry(n.clone()).or_default();
            self.ensure(&n, d);
            let v = d.content.as_ref().map_or(0.0, |c| c.version);
            (d.exists && v > 0.0).then_some((n, v))
        };
        let out = names.into_iter().filter_map(version).collect();
        all.retain(|_, d| !d.is_idle());
        out
    }

    fn ensure(&self, name: &str, d: &mut Database) -> bool {
        if d.content.is_none()
            && let Some((c, exists)) = self.load(name)
        {
            (d.content, d.exists) = (Some(c), exists);
        }
        d.content.is_some()
    }

    /// Without a version, any is fine. The answer comes through `tell`.
    pub fn open(&self, request: u64, name: &str, version: Option<f64>, tell: Tell) {
        self.ask(name, Request { id: request, wish: Wish::Open(version), tell, asked: false });
    }

    pub fn delete(&self, request: u64, name: &str, tell: Tell) {
        self.ask(name, Request { id: request, wish: Wish::Delete, tell, asked: false });
    }

    fn ask(&self, name: &str, r: Request) {
        let mut all = self.lock();
        let d = all.entry(name.into()).or_default();
        d.requests.push_back(r);
        self.proceed(name, d);
        all.retain(|_, d| !d.is_idle());
    }

    /// Answers requests as far as possible, one after the other.
    fn proceed(&self, name: &str, d: &mut Database) {
        while d.upgrading.is_none() && !d.requests.is_empty() {
            let ok = self.ensure(name, d);
            let version = d.content.as_ref().map_or(0.0, |c| c.version);
            let Some(r) = d.requests.front_mut() else { return };
            if !ok {
                (r.tell.f)(Happened::Refused { request: r.id, why: "UnknownError" });
                d.requests.pop_front();
                continue;
            }
            let to = match r.wish {
                Wish::Open(None) if version > 0.0 => version,
                Wish::Open(None) => 1.0,
                Wish::Open(Some(v)) if v < version => {
                    (r.tell.f)(Happened::Refused { request: r.id, why: "VersionError" });
                    d.requests.pop_front();
                    continue;
                }
                Wish::Open(Some(v)) => v,
                Wish::Delete => 0.0,
            };
            if to != version && !d.connections.is_empty() {
                // The others have to leave first.
                if !std::mem::replace(&mut r.asked, true) {
                    let to = (to > 0.0).then_some(to);
                    for c in &d.connections {
                        (c.tell.f)(Happened::Change { connection: c.id, from: version, to });
                    }
                    (r.tell.f)(Happened::Blocked { request: r.id, from: version, to });
                }
                return;
            }
            let Some(r) = d.requests.pop_front() else { return };
            if matches!(r.wish, Wish::Delete) {
                self.depot.call(&self.name, FileCall::Remove(name.into()));
                (d.content, d.exists) = (None, false);
                (r.tell.f)(Happened::Deleted { request: r.id, version });
                continue;
            }
            let id = next();
            d.connections.push(Connection { id, tell: r.tell.clone() });
            let mut upgrade = None;
            if to != version {
                let t = next();
                d.upgrading = Some(id);
                d.transactions.push(Transaction {
                    id: t,
                    connection: id,
                    scope: Vec::new(),
                    mode: Mode::Upgrade,
                    started: true,
                    changes: vec![Change::Version(to)],
                    size: 0,
                    undo: vec![Undo::Version(version)],
                    tell: r.tell.clone(),
                });
                if let Some(c) = &mut d.content {
                    c.version = to;
                }
                upgrade = Some((version, t));
            }
            (r.tell.f)(Happened::Opened { request: r.id, connection: id, version: to, upgrade });
        }
    }

    /// Ends a connection. Its transactions have to be over.
    pub fn close(&self, name: &str, connection: u64) {
        let mut all = self.lock();
        if let Some(d) = all.get_mut(name) {
            d.connections.retain(|c| c.id != connection);
            self.proceed(name, d);
        }
        all.retain(|_, d| !d.is_idle());
    }

    /// A thread has ended: nobody has to wait for it any more.
    pub fn leave(&self, owner: u64) {
        let mut open = Vec::new();
        {
            let mut all = self.lock();
            for (name, d) in all.iter_mut() {
                d.requests.retain(|r| r.tell.owner != owner);
                let own = d.transactions.iter().filter(|t| t.tell.owner == owner);
                open.extend(own.map(|t| (name.clone(), t.id)));
            }
        }
        for (name, t) in open {
            let _ = self.finish(&name, t, false);
        }
        let mut all = self.lock();
        for (name, d) in all.iter_mut() {
            d.connections.retain(|c| c.tell.owner != owner);
            self.proceed(name, d);
        }
        all.retain(|_, d| !d.is_idle());
    }

    /// Stores with their indexes.
    pub fn stores(&self, name: &str) -> Vec<(StoreInfo, Vec<IndexInfo>)> {
        let all = self.lock();
        let stores = all.get(name).and_then(|d| d.content.as_ref()).map(|c| &c.stores);
        let one = |s: &Store| (s.info.clone(), s.indexes.iter().map(|i| i.info.clone()).collect());
        stores.into_iter().flatten().map(one).collect()
    }

    // ---- Transactions ----

    pub fn begin(&self, name: &str, connection: u64, scope: Vec<String>, mode: Mode, tell: Tell) -> u64 {
        let id = next();
        let mut all = self.lock();
        if let Some(d) = all.get_mut(name) {
            d.transactions.push(Transaction {
                id,
                connection,
                scope,
                mode,
                started: false,
                changes: Vec::new(),
                size: 0,
                undo: Vec::new(),
                tell,
            });
            d.start_waiting();
        }
        id
    }

    /// Keeps the changes or takes them back.
    pub fn finish(&self, name: &str, transaction: u64, keep: bool) -> Outcome<()> {
        let mut all = self.lock();
        let d = all.get_mut(name).ok_or(Failure::Gone)?;
        let i = d.transactions.iter().position(|t| t.id == transaction).ok_or(Failure::Gone)?;
        let t = d.transactions.remove(i);
        let mut result = Ok(());
        let content = d.content.as_mut().ok_or(Failure::Gone)?;
        let mut undo = !keep;
        if keep && !t.changes.is_empty() {
            let bytes = batch(&t.changes);
            let length = bytes.len() as u64;
            match self.depot.call(&self.name, FileCall::Append(name.into(), bytes)) {
                FileAnswer::Number(end) if end >= length => {
                    d.exists = true;
                    // Large values are in the file now.
                    let mut at = end - length + 12;
                    let mut skipped = Vec::new();
                    for c in &t.changes {
                        skipped.clear();
                        c.write(&mut skipped);
                        at += skipped.len() as u64;
                        if let Change::Put { store, key, value, .. } = c
                            && value.len() > SMALL
                            && let Some(r) = content.store(*store).and_then(|s| s.records.get_mut(key))
                            && matches!(&r.value, Place::Here(b) if **b == **value)
                        {
                            let n = value.len() as u32;
                            r.value = Place::File { at: at - u64::from(n), length: n };
                        }
                    }
                }
                _ => {
                    undo = true;
                    result = Err(Failure::Quota);
                }
            }
        }
        if undo {
            for u in t.undo.into_iter().rev() {
                content.undo(u);
            }
        }
        if d.upgrading == Some(t.connection) && t.mode == Mode::Upgrade {
            d.upgrading = None;
            self.proceed(name, d);
        }
        d.start_waiting();
        all.retain(|_, d| !d.is_idle());
        result
    }

    /// Runs something for a transaction that has started.
    fn with<T>(
        &self,
        name: &str,
        transaction: u64,
        store: u32,
        f: impl FnOnce(&mut Transaction, &mut Store) -> Outcome<T>,
    ) -> Outcome<T> {
        let mut all = self.lock();
        let d = all.get_mut(name).ok_or(Failure::Gone)?;
        let t = d.transactions.iter_mut().find(|t| t.id == transaction && t.started).ok_or(Failure::Gone)?;
        let s = d.content.as_mut().and_then(|c| c.store(store)).ok_or(Failure::NoStore)?;
        if t.mode != Mode::Upgrade && !t.scope.contains(&s.info.name) {
            return Err(Failure::NoStore);
        }
        f(t, s)
    }

    /// Changes stores and indexes; only while upgrading.
    fn upgrade<T>(
        &self,
        name: &str,
        transaction: u64,
        f: impl FnOnce(&mut Transaction, &mut Content) -> Outcome<T>,
    ) -> Outcome<T> {
        let mut all = self.lock();
        let d = all.get_mut(name).ok_or(Failure::Gone)?;
        let is_it = |t: &&mut Transaction| t.id == transaction && t.mode == Mode::Upgrade;
        let t = d.transactions.iter_mut().find(is_it).ok_or(Failure::Gone)?;
        f(t, d.content.as_mut().ok_or(Failure::Gone)?)
    }

    pub fn add_store(&self, db: &str, t: u64, name: &str, path: &str, auto: bool) -> Outcome<u32> {
        self.upgrade(db, t, |t, c| {
            let id = c.next_id;
            c.next_id += 1;
            let info = StoreInfo { id, name: name.into(), path: path.into(), auto };
            t.changes.push(Change::AddStore(info.clone()));
            t.undo.push(Undo::NewStore(id));
            c.stores.push(Store { info, next_key: 1.0, records: BTreeMap::new(), indexes: Vec::new() });
            Ok(id)
        })
    }

    pub fn drop_store(&self, db: &str, t: u64, id: u32) -> Outcome<()> {
        self.upgrade(db, t, |t, c| {
            let at = c.stores.iter().position(|s| s.info.id == id).ok_or(Failure::NoStore)?;
            t.undo.push(Undo::Store(at, Box::new(c.stores.remove(at))));
            t.changes.push(Change::DropStore(id));
            Ok(())
        })
    }

    pub fn rename_store(&self, db: &str, t: u64, id: u32, name: &str) -> Outcome<()> {
        self.upgrade(db, t, |t, c| {
            let s = c.store(id).ok_or(Failure::NoStore)?;
            t.undo.push(Undo::StoreInfo(s.info.clone()));
            t.changes.push(Change::RenameStore(id, name.into()));
            s.info.name = name.into();
            Ok(())
        })
    }

    pub fn add_index(&self, db: &str, t: u64, store: u32, mut info: IndexInfo) -> Outcome<u32> {
        self.upgrade(db, t, |t, c| {
            info.id = c.next_id;
            c.next_id += 1;
            let s = c.store(store).ok_or(Failure::NoStore)?;
            t.undo.push(Undo::NewIndex(store, info.id));
            t.changes.push(Change::AddIndex(store, info.clone()));
            let id = info.id;
            s.indexes.push(Index { info, entries: BTreeSet::new() });
            Ok(id)
        })
    }

    /// Adds the keys that a record has in a new index.
    pub fn fill_index(&self, db: &str, t: u64, store: u32, index: u32, key: &Key, keys: Vec<Key>) -> Outcome<()> {
        let value = {
            let mut all = self.lock();
            let c = all.get_mut(db).and_then(|d| d.content.as_mut()).ok_or(Failure::Gone)?;
            c.store(store).and_then(|s| s.records.get(key)).map(|r| r.value.clone()).ok_or(Failure::Gone)?
        };
        let value = self.value(db, &value).ok_or(Failure::Quota)?;
        self.with(db, t, store, |t, s| {
            let x = s.index(index).ok_or(Failure::NoStore)?;
            for k in &keys {
                if x.info.unique && x.has(k, None) {
                    return Err(Failure::Constraint);
                }
                x.entries.insert((k.clone(), key.clone()));
            }
            let r = s.records.get_mut(key).ok_or(Failure::Gone)?;
            r.indexed.extend(keys.into_iter().map(|k| (index, k)));
            t.undo.push(Undo::Indexed(store, key.clone(), index));
            let indexed = r.indexed.clone();
            t.note(Change::Put { store, key: key.clone(), indexed, value: value.to_vec() })
        })
    }

    pub fn drop_index(&self, db: &str, t: u64, store: u32, id: u32) -> Outcome<()> {
        self.upgrade(db, t, |t, c| {
            let s = c.store(store).ok_or(Failure::NoStore)?;
            let at = s.indexes.iter().position(|i| i.info.id == id).ok_or(Failure::NoStore)?;
            let x = s.indexes.remove(at);
            s.records.values_mut().for_each(|r| r.indexed.retain(|(i, _)| *i != id));
            t.undo.push(Undo::Index(store, at, Box::new(x)));
            t.changes.push(Change::DropIndex(store, id));
            Ok(())
        })
    }

    pub fn rename_index(&self, db: &str, t: u64, store: u32, id: u32, name: &str) -> Outcome<()> {
        self.upgrade(db, t, |t, c| {
            let x = c.store(store).and_then(|s| s.index(id)).ok_or(Failure::NoStore)?;
            t.undo.push(Undo::IndexInfo(store, x.info.clone()));
            t.changes.push(Change::RenameIndex(store, id, name.into()));
            x.info.name = name.into();
            Ok(())
        })
    }

    // ---- Records ----

    /// The next number for stores that give out their keys. `used` is one that
    /// a page has chosen itself.
    pub fn next_key(&self, db: &str, t: u64, store: u32, used: Option<f64>) -> Outcome<f64> {
        const LAST: f64 = 9_007_199_254_740_992.0;
        self.with(db, t, store, |t, s| {
            let old = s.next_key;
            let key = match used {
                Some(n) if n < old => return Ok(n),
                Some(n) => n.floor().min(LAST),
                None if old > LAST => return Err(Failure::Constraint),
                None => old,
            };
            t.undo.push(Undo::NextKey(store, old));
            s.next_key = key + 1.0;
            t.changes.push(Change::NextKey(store, s.next_key));
            Ok(key)
        })
    }

    pub fn put(
        &self,
        db: &str,
        t: u64,
        store: u32,
        (key, value): (Key, Vec<u8>),
        indexed: Vec<(u32, Key)>,
        only_new: bool,
    ) -> Outcome<()> {
        self.with(db, t, store, |t, s| {
            if only_new && s.records.contains_key(&key) {
                return Err(Failure::Constraint);
            }
            for (i, k) in &indexed {
                if s.index(*i).is_some_and(|x| x.info.unique && x.has(k, Some(&key))) {
                    return Err(Failure::Constraint);
                }
            }
            let r = Record { value: Place::Here(value.as_slice().into()), indexed: indexed.clone() };
            let old = s.insert(key.clone(), r);
            t.undo.push(Undo::Record(store, key.clone(), old));
            t.note(Change::Put { store, key, indexed, value })
        })
    }

    pub fn remove(&self, db: &str, t: u64, store: u32, range: &Range) -> Outcome<()> {
        self.with(db, t, store, |t, s| {
            if range.is_empty() {
                return Ok(());
            }
            let all: Vec<Key> = s.records.range(range.bounds()).map(|(k, _)| k.clone()).collect();
            if all.len() == s.records.len() && all.len() > 1 {
                t.changes.push(Change::Clear(store));
                all.into_iter().for_each(|k| {
                    let old = s.remove(&k);
                    t.undo.push(Undo::Record(store, k, old));
                });
                return Ok(());
            }
            for k in all {
                let old = s.remove(&k);
                t.undo.push(Undo::Record(store, k.clone(), old));
                t.note(Change::Delete(store, k))?;
            }
            Ok(())
        })
    }

    /// Up to `count` places in a store or one of its indexes, in one direction.
    /// `after` is where the last search ended. With `unique`, each key counts
    /// once.
    #[allow(clippy::too_many_arguments)]
    pub fn find(
        &self,
        db: &str,
        t: u64,
        (store, index): (u32, Option<u32>),
        range: &Range,
        after: Option<&Found>,
        (backwards, unique): (bool, bool),
        count: usize,
    ) -> Outcome<Vec<Found>> {
        self.with(db, t, store, |_, s| {
            if range.is_empty() {
                return Ok(Vec::new());
            }
            let Some(index) = index else {
                let mut range = range.clone();
                if let Some(a) = after {
                    let limit = Some((a.key.clone(), true));
                    if backwards {
                        range.to = limit
                    } else {
                        range.from = limit
                    }
                    if range.is_empty() {
                        return Ok(Vec::new());
                    }
                }
                let all = s.records.range(range.bounds()).map(|(k, _)| k);
                let place = |k: &Key| Found { key: k.clone(), primary: k.clone() };
                return Ok(match backwards {
                    true => all.rev().take(count).map(place).collect(),
                    false => all.take(count).map(place).collect(),
                });
            };
            let x = s.index(index).ok_or(Failure::NoStore)?;
            let none: Key = Arc::from(&[][..]);
            // The first and the last place that may count.
            let mut low = match &range.from {
                Some((k, _)) => Bound::Included((k.clone(), none.clone())),
                None => Bound::Unbounded,
            };
            let mut high = Bound::Unbounded;
            if let Some(a) = after {
                let limit = Bound::Excluded((a.key.clone(), a.primary.clone()));
                if backwards { high = limit } else { low = limit }
            }
            let mut out: Vec<Found> = Vec::new();
            let last = after.map(|a| a.key.clone());
            let mut visit = |(k, p): &(Key, Key)| {
                if !range.has(k) {
                    let past = if backwards {
                        range.from.as_ref().is_some_and(|(f, _)| k < f)
                    } else {
                        range.to.as_ref().is_some_and(|(t, _)| k > t)
                    };
                    return !past;
                }
                if unique {
                    if last.as_ref() == Some(k) {
                        return true;
                    }
                    if let Some(l) = out.last_mut()
                        && l.key == *k
                    {
                        // Backwards, the first of the equal ones counts.
                        if backwards {
                            l.primary = p.clone();
                        }
                        return true;
                    }
                }
                if out.len() >= count {
                    return false;
                }
                out.push(Found { key: k.clone(), primary: p.clone() });
                true
            };
            let all = x.entries.range((low, high));
            match backwards {
                true => all.rev().take_while(|e| visit(e)).for_each(drop),
                false => all.take_while(|e| visit(e)).for_each(drop),
            }
            Ok(out)
        })
    }

    pub fn count(&self, db: &str, t: u64, at: (u32, Option<u32>), range: &Range) -> Outcome<usize> {
        if at.1.is_none() && *range == Range::default() {
            return self.with(db, t, at.0, |_, s| Ok(s.records.len()));
        }
        self.find(db, t, at, range, None, (false, false), usize::MAX).map(|l| l.len())
    }

    /// The value of a record.
    pub fn get(&self, db: &str, t: u64, store: u32, key: &Key) -> Outcome<Option<Arc<[u8]>>> {
        let place = self.with(db, t, store, |_, s| Ok(s.records.get(key).map(|r| r.value.clone())))?;
        let Some(p) = place else { return Ok(None) };
        // Without the lock: others can go on while the disk works. Nothing
        // moves in the file as long as somebody has the database open.
        self.value(db, &p).map(Some).ok_or(Failure::Quota)
    }

    /// The values of many records. Neighbours in the file are read at once.
    pub fn get_all(&self, db: &str, t: u64, store: u32, keys: &[Key]) -> Outcome<Vec<Option<Arc<[u8]>>>> {
        const GAP: u64 = 16 << 10;
        let of = |s: &Store| keys.iter().map(|k| s.records.get(k).map(|r| r.value.clone())).collect::<Vec<_>>();
        let places = self.with(db, t, store, |_, s| Ok(of(s)))?;
        let mut out: Vec<Option<Arc<[u8]>>> = vec![None; places.len()];
        let mut far: Vec<(u64, u64, usize)> = Vec::new();
        for (i, p) in places.into_iter().enumerate() {
            match p {
                Some(Place::Here(b)) => out[i] = Some(b),
                Some(Place::File { at, length }) => far.push((at, at + u64::from(length), i)),
                None => {}
            }
        }
        far.sort_unstable();
        let mut rest = &far[..];
        while let Some((from, first_end, _)) = rest.first().copied() {
            let (mut end, mut n) = (first_end, 0);
            for (a, b, _) in rest {
                if n > 0 && (*a > end + GAP || b - from > CHUNK) {
                    break;
                }
                (end, n) = (end.max(*b), n + 1);
            }
            let call = FileCall::Read { name: db.into(), from, length: end - from };
            let FileAnswer::Bytes(bytes) = self.depot.call(&self.name, call) else { return Err(Failure::Quota) };
            for (a, b, i) in &rest[..n] {
                let part = bytes.get((a - from) as usize..(b - from) as usize).ok_or(Failure::Quota)?;
                out[*i] = Some(part.into());
            }
            rest = &rest[n..];
        }
        Ok(out)
    }
}

impl Index {
    /// Whether another record has this key.
    fn has(&self, k: &Key, except: Option<&Key>) -> bool {
        let none: Key = Arc::from(&[][..]);
        self.entries.range((k.clone(), none)..).take_while(|(x, _)| x == k).any(|(_, p)| Some(p) != except)
    }
}

impl Transaction {
    fn note(&mut self, c: Change) -> Outcome<()> {
        if let Change::Put { value, key, .. } = &c {
            self.size += value.len() + key.len();
        }
        if self.size > MAX_CHANGES {
            return Err(Failure::Quota);
        }
        self.changes.push(c);
        Ok(())
    }
}

impl Database {
    fn is_idle(&self) -> bool {
        self.connections.is_empty() && self.requests.is_empty() && self.transactions.is_empty()
    }

    /// Lets those begin that nobody before them stands in the way of.
    fn start_waiting(&mut self) {
        for i in 0..self.transactions.len() {
            let (before, rest) = self.transactions.split_at_mut(i);
            let t = &mut rest[0];
            let blocks = |b: &Transaction| {
                b.mode == Mode::Upgrade
                    || (b.mode != Mode::Read || t.mode != Mode::Read) && b.scope.iter().any(|s| t.scope.contains(s))
            };
            if !t.started && !before.iter().any(blocks) {
                t.started = true;
                (t.tell.f)(Happened::Started { transaction: t.id });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ear() -> (Tell, Arc<Mutex<Vec<Happened>>>) {
        let all = Arc::new(Mutex::new(Vec::new()));
        let copy = all.clone();
        (Tell { owner: 1, f: Arc::new(move |h| copy.lock().expect("lock").push(h)) }, all)
    }

    fn key(s: &str) -> Key {
        s.as_bytes().into()
    }

    fn origin(depot: &Arc<Depot>) -> Origin {
        Origin { name: "https://a.example".into(), depot: depot.clone(), all: Mutex::default() }
    }

    fn opened(all: &Mutex<Vec<Happened>>) -> (u64, Option<(f64, u64)>) {
        match all.lock().expect("lock").drain(..).next_back() {
            Some(Happened::Opened { connection, upgrade, .. }) => (connection, upgrade),
            h => panic!("{h:?}"),
        }
    }

    #[test]
    fn everything_is_there_after_opening_again() {
        let depot = Arc::new(Depot::default());
        let (tell, heard) = ear();
        let o = origin(&depot);
        o.open(1, "d", Some(2.0), tell.clone());
        let (c, up) = opened(&heard);
        let t = up.expect("new").1;
        let s = o.add_store("d", t, "s", "", true).expect("store");
        let info = IndexInfo { id: 0, name: "i".into(), path: "x".into(), unique: false, multi: false };
        let i = o.add_index("d", t, s, info).expect("index");
        for (k, x) in [("a", "2"), ("b", "1"), ("c", "2")] {
            let value = k.repeat(100).into_bytes();
            o.put("d", t, s, (key(k), value), vec![(i, key(x))], true).expect("put");
        }
        assert_eq!(o.finish("d", t, true), Ok(()));
        let t = o.begin("d", c, vec!["s".into()], Mode::Write, tell.clone());
        o.remove("d", t, s, &Range::only(key("a"))).expect("removed");
        assert_eq!(o.count("d", t, (s, None), &Range::default()), Ok(2));
        o.finish("d", t, false).expect("taken back");
        o.close("d", c);
        assert_eq!(o.databases(), [("d".to_string(), 2.0)]);

        let o = origin(&depot);
        heard.lock().expect("lock").clear();
        o.open(2, "d", None, tell.clone());
        let (c, up) = opened(&heard);
        assert_eq!(up, None);
        let t = o.begin("d", c, vec!["s".into()], Mode::Read, tell);
        let names =
            |l: Vec<Found>| l.iter().map(|f| String::from_utf8_lossy(&f.primary).into_owned()).collect::<String>();
        let find = |back, unique| {
            names(o.find("d", t, (s, Some(i)), &Range::default(), None, (back, unique), 9).expect("found"))
        };
        assert_eq!(
            (find(false, false), find(true, false), find(false, true), find(true, true)),
            ("bac".into(), "cab".into(), "ba".into(), "ab".into())
        );
        assert_eq!(o.get("d", t, s, &key("c")).expect("read").map(|v| v.len()), Some(100));
        let all = o.get_all("d", t, s, &[key("c"), key("x"), key("a")]).expect("read");
        let texts: Vec<_> = all.iter().map(|v| v.as_ref().map(|v| (v[0], v.len()))).collect();
        assert_eq!(texts, [Some((b'c', 100)), None, Some((b'a', 100))]);
    }

    #[test]
    fn broken_files_do_no_harm() {
        let depot = Arc::new(Depot::default());
        let o = origin(&depot);
        let (tell, heard) = ear();
        o.open(1, "d", None, tell.clone());
        let t = opened(&heard).1.expect("new").1;
        let s = o.add_store("d", t, "s", "", false).expect("store");
        o.put("d", t, s, (key("k"), vec![7; 200]), Vec::new(), false).expect("put");
        o.finish("d", t, true).expect("kept");
        let read = FileCall::Read { name: "d".into(), from: 0, length: 9999 };
        let FileAnswer::Bytes(good) = depot.call(&o.name, read) else { panic!() };
        for i in 0..good.len() {
            for (cut, value) in [(i, 0), (good.len(), 255), (good.len(), 1)] {
                let mut b = good[..cut].to_vec();
                if let Some(x) = b.get_mut(i) {
                    *x ^= value;
                }
                depot.call(&o.name, FileCall::Replace("x".into(), b.clone()));
                let _ = o.load("x");
                // Past the checksum as well.
                Content::default().read(b.get(12..).unwrap_or_default(), 0);
            }
        }
    }

    #[test]
    fn writers_wait_for_each_other() {
        let depot = Arc::new(Depot::default());
        let o = origin(&depot);
        let (tell, heard) = ear();
        o.open(1, "d", None, tell.clone());
        let (c, up) = opened(&heard);
        o.add_store("d", up.expect("new").1, "s", "", false).expect("store");
        o.finish("d", up.expect("new").1, true).expect("kept");
        let begin = |mode| o.begin("d", c, vec!["s".into()], mode, tell.clone());
        let (a, b, w, r) = (begin(Mode::Read), begin(Mode::Read), begin(Mode::Write), begin(Mode::Read));
        let started = || -> Vec<u64> {
            let is = |h: Happened| if let Happened::Started { transaction } = h { Some(transaction) } else { None };
            heard.lock().expect("lock").drain(..).filter_map(is).collect()
        };
        assert_eq!(started(), [a, b]);
        o.finish("d", a, true).expect("over");
        assert_eq!(started(), []);
        o.finish("d", b, true).expect("over");
        assert_eq!(started(), [w]);
        o.finish("d", w, true).expect("over");
        assert_eq!(started(), [r]);
        o.leave(1);
        assert!(o.lock().is_empty());
    }
}
