//! `localStorage` and `sessionStorage`.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Per origin, counted in UTF-16 units as everywhere.
const LIMIT: usize = 5 << 20;

type Items = BTreeMap<String, String>;

/// Texts by origin. Each site sees its own only.
#[derive(Default)]
pub struct Storage {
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

    pub fn get(&self, origin: &str, key: &str) -> Option<String> {
        self.lock().get(origin)?.get(key).cloned()
    }

    /// Returns false if there is no room.
    pub fn set(&self, origin: &str, key: &str, value: &str) -> bool {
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
        if self.lock().get_mut(origin).is_some_and(|i| i.remove(key).is_some()) {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn clear(&self, origin: &str) {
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
