//! `localStorage` and `sessionStorage`.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// Per origin, counted in UTF-16 units as everywhere.
const LIMIT: usize = 5 << 20;

/// Bytes of an origin that are worth a copy, see [`Mirror`].
const MIRRORED: usize = 1 << 20;

type Items = BTreeMap<String, String>;

/// What a page does to its storage.
#[derive(Clone, Debug, PartialEq)]
pub enum StoreCall {
    Get {
        origin: String,
        key: String,
    },
    Set {
        origin: String,
        key: String,
        value: String,
    },
    Remove {
        origin: String,
        key: String,
    },
    Clear {
        origin: String,
    },
    Keys {
        origin: String,
    },
    /// Everything, for a [`Mirror`].
    All {
        origin: String,
    },
}

impl StoreCall {
    pub fn origin(&self) -> &str {
        match self {
            StoreCall::Get { origin, .. }
            | StoreCall::Set { origin, .. }
            | StoreCall::Remove { origin, .. }
            | StoreCall::Clear { origin }
            | StoreCall::Keys { origin }
            | StoreCall::All { origin } => origin,
        }
    }

    pub fn set_origin(&mut self, to: String) {
        match self {
            StoreCall::Get { origin, .. }
            | StoreCall::Set { origin, .. }
            | StoreCall::Remove { origin, .. }
            | StoreCall::Clear { origin }
            | StoreCall::Keys { origin }
            | StoreCall::All { origin } => *origin = to,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StoreAnswer {
    Text(Option<String>),
    Done(bool),
    Keys(Vec<String>),
    /// `None` if it is too much to have twice.
    All(Option<Vec<(String, String)>>),
}

type Remote = Box<dyn Fn(StoreCall) -> StoreAnswer + Send + Sync>;

/// Texts by origin. Each site sees its own only.
#[derive(Default)]
pub struct Storage {
    /// Where the texts are kept instead of here.
    remote: Option<Remote>,
    all: Mutex<BTreeMap<String, Items>>,
    dirty: AtomicBool,
    /// Called after the user has cleared something.
    pub watch: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

pub type Shared = Arc<Storage>;

fn size(s: &str) -> usize {
    s.encode_utf16().count()
}

impl Storage {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Items>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn remote(f: impl Fn(StoreCall) -> StoreAnswer + Send + Sync + 'static) -> Storage {
        Storage { remote: Some(Box::new(f)), ..Default::default() }
    }

    /// Does what a page in another process asks for.
    pub fn answer(&self, c: StoreCall) -> StoreAnswer {
        match c {
            StoreCall::Get { origin, key } => StoreAnswer::Text(self.get(&origin, &key)),
            StoreCall::Set { origin, key, value } => StoreAnswer::Done(self.set(&origin, &key, &value)),
            StoreCall::Remove { origin, key } => {
                self.remove(&origin, &key);
                StoreAnswer::Done(true)
            }
            StoreCall::Clear { origin } => {
                self.clear(&origin);
                StoreAnswer::Done(true)
            }
            StoreCall::Keys { origin } => StoreAnswer::Keys(self.keys(&origin)),
            StoreCall::All { origin } => StoreAnswer::All(self.all(&origin)),
        }
    }

    fn all(&self, origin: &str) -> Option<Vec<(String, String)>> {
        let all = self.lock();
        let Some(items) = all.get(origin) else { return Some(Vec::new()) };
        let bytes: usize = items.iter().map(|(k, v)| k.len() + v.len()).sum();
        (bytes <= MIRRORED).then(|| items.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    pub fn get(&self, origin: &str, key: &str) -> Option<String> {
        if let Some(r) = &self.remote {
            let StoreAnswer::Text(t) = r(StoreCall::Get { origin: origin.into(), key: key.into() }) else {
                return None;
            };
            return t;
        }
        self.lock().get(origin)?.get(key).cloned()
    }

    /// Returns false if there is no room.
    pub fn set(&self, origin: &str, key: &str, value: &str) -> bool {
        if let Some(r) = &self.remote {
            let call = StoreCall::Set { origin: origin.into(), key: key.into(), value: value.into() };
            return r(call) == StoreAnswer::Done(true);
        }
        let mut all = self.lock();
        let items = all.entry(origin.into()).or_default();
        let others: usize = items.iter().filter(|(k, _)| *k != key).map(|(k, v)| size(k) + size(v)).sum();
        if others + size(key) + size(value) > LIMIT {
            return false;
        }
        items.insert(key.into(), value.into());
        self.dirty.store(true, Ordering::Relaxed);
        true
    }

    pub fn remove(&self, origin: &str, key: &str) {
        if let Some(r) = &self.remote {
            r(StoreCall::Remove { origin: origin.into(), key: key.into() });
            return;
        }
        if self.lock().get_mut(origin).is_some_and(|i| i.remove(key).is_some()) {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn clear(&self, origin: &str) {
        if let Some(r) = &self.remote {
            r(StoreCall::Clear { origin: origin.into() });
            return;
        }
        if self.lock().remove(origin).is_some() {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    /// `None` clears everything, otherwise one registrable domain.
    pub fn clear_site(&self, partition: Option<&str>) {
        let belongs = |origin: &str| {
            url::Url::parse(origin).is_ok_and(|u| Some(crate::cookies::partition(&u).as_str()) == partition)
        };
        self.lock().retain(|origin, _| partition.is_some() && !belongs(origin));
        self.dirty.store(true, Ordering::Relaxed);
        if let Some(w) = self.watch.get() {
            w();
        }
    }

    pub fn keys(&self, origin: &str) -> Vec<String> {
        if let Some(r) = &self.remote {
            let StoreAnswer::Keys(k) = r(StoreCall::Keys { origin: origin.into() }) else { return Vec::new() };
            return k;
        }
        self.lock().get(origin).map(|i| i.keys().cloned().collect()).unwrap_or_default()
    }

    /// The text to save, if anything changed since the last time.
    pub fn to_save(&self) -> Option<String> {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return None;
        }
        let mut out = String::new();
        for (origin, items) in self.lock().iter() {
            for (k, v) in items {
                let _ = writeln!(out, "{}\t{}\t{}", escape(origin), escape(k), escape(v));
            }
        }
        Some(out)
    }

    pub fn load(&self, text: &str) {
        let mut all = self.lock();
        for line in text.lines() {
            let mut parts = line.split('\t').map(unescape);
            if let (Some(o), Some(k), Some(v)) = (parts.next(), parts.next(), parts.next()) {
                all.entry(o).or_default().insert(k, v);
            }
        }
    }
}

/// The only process that uses an origin keeps a copy, so that its scripts need
/// not wait for the other end.
#[derive(Default)]
pub struct Mirror {
    copy: Storage,
    origins: Mutex<Origins>,
}

#[derive(Default)]
struct Origins {
    /// Whether there is a copy, or it would be too large.
    known: BTreeMap<String, bool>,
    /// Goes up when somebody else has changed something.
    version: u64,
}

impl Mirror {
    fn lock(&self) -> MutexGuard<'_, Origins> {
        self.origins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does `c`. `ask` waits for the answer of the other end, `tell` does not.
    pub fn answer(
        &self,
        c: StoreCall,
        ask: impl Fn(StoreCall) -> StoreAnswer,
        tell: impl Fn(StoreCall),
    ) -> StoreAnswer {
        let origin = c.origin().to_string();
        let (known, version) = {
            let o = self.lock();
            (o.known.get(&origin).copied(), o.version)
        };
        // Nothing may be locked while waiting: `forget` comes the same way as
        // the answer.
        let all = known.is_none().then(|| ask(StoreCall::All { origin: origin.clone() }));
        let mut o = self.lock();
        if let Some(all) = all
            && o.version == version
            && !o.known.contains_key(&origin)
        {
            let items = if let StoreAnswer::All(a) = all { a } else { None };
            o.known.insert(origin.clone(), items.is_some());
            self.copy.lock().insert(origin.clone(), items.into_iter().flatten().collect());
        }
        if o.known.get(&origin) != Some(&true) {
            drop(o);
            return ask(c);
        }
        let changes = match &c {
            StoreCall::Set { key, value, .. } => self.copy.get(&origin, key).as_ref() != Some(value),
            StoreCall::Remove { key, .. } => self.copy.get(&origin, key).is_some(),
            StoreCall::Clear { .. } => true,
            _ => false,
        };
        let answer = self.copy.answer(c.clone());
        if changes && answer == StoreAnswer::Done(true) {
            tell(c);
        }
        answer
    }

    /// Somebody else has changed something.
    pub fn forget(&self) {
        let mut o = self.lock();
        o.version += 1;
        o.known.clear();
        self.copy.lock().clear();
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t")
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some(c) => c,
                None => '\\',
            },
            c => c,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors() {
        let (far, m) = (Storage::default(), Mirror::default());
        far.set("a", "old", "1");
        far.set("big", "k", &"x".repeat(MIRRORED + 1));
        let asked = Mutex::new(0);
        let ask = |c| {
            *asked.lock().expect("count") += 1;
            far.answer(c)
        };
        let set = |o: &str, k: &str, v: &str| StoreCall::Set { origin: o.into(), key: k.into(), value: v.into() };
        let get = |o: &str, k: &str| StoreCall::Get { origin: o.into(), key: k.into() };
        let does = |c| m.answer(c, ask, |c| drop(far.answer(c)));
        let text = |t: &str| StoreAnswer::Text(Some(t.into()));
        assert_eq!(does(get("a", "old")), text("1"));
        assert_eq!(does(set("a", "new", "2")), StoreAnswer::Done(true));
        assert_eq!(does(set("a", "full", &"x".repeat(LIMIT))), StoreAnswer::Done(false));
        assert_eq!(does(StoreCall::Remove { origin: "a".into(), key: "old".into() }), StoreAnswer::Done(true));
        assert_eq!((does(get("a", "new")), far.get("a", "new").as_deref()), (text("2"), Some("2")));
        assert_eq!(far.keys("a"), ["new"]);
        assert_eq!(*asked.lock().expect("count"), 1);
        // Too large for a copy, and changed by others.
        assert_eq!(does(set("big", "l", "3")), StoreAnswer::Done(true));
        assert_eq!((does(get("big", "l")), far.get("big", "l").as_deref()), (text("3"), Some("3")));
        far.clear_site(None);
        m.forget();
        assert_eq!(does(get("a", "new")), StoreAnswer::Text(None));
    }

    #[test]
    fn saving() {
        let s = Storage::default();
        assert!(s.to_save().is_none());
        assert!(s.set("https://a.com", "k\t1", "line\nwith \\ and \\n"));
        assert!(s.set("https://b.com", "k", "x"));
        assert!(!s.set("https://b.com", "big", &"x".repeat(LIMIT)));
        let t = Storage::default();
        t.load(&s.to_save().expect("changed"));
        assert_eq!(t.get("https://a.com", "k\t1").as_deref(), Some("line\nwith \\ and \\n"));
        assert_eq!(t.keys("https://b.com"), ["k"]);
        t.clear("https://b.com");
        assert_eq!(t.get("https://b.com", "k"), None);
    }
}
