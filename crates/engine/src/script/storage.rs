//! `localStorage` and `sessionStorage`.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Per origin, counted in UTF-16 units as everywhere.
const LIMIT: usize = 5 << 20;

type Items = BTreeMap<String, String>;

/// What a page does to its storage.
#[derive(Clone, Debug, PartialEq)]
pub enum StoreCall {
    Get { origin: String, key: String },
    Set { origin: String, key: String, value: String },
    Remove { origin: String, key: String },
    Clear { origin: String },
    Keys { origin: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum StoreAnswer {
    Text(Option<String>),
    Done(bool),
    Keys(Vec<String>),
}

type Remote = Box<dyn Fn(StoreCall) -> StoreAnswer + Send + Sync>;

/// Texts by origin. Each site sees its own only.
#[derive(Default)]
pub struct Storage {
    /// Where the texts are kept instead of here.
    remote: Option<Remote>,
    all: Mutex<BTreeMap<String, Items>>,
    dirty: AtomicBool,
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
        }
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
