//! The shared site store: tabs of one site keep one copy of everything that is
//! identical between them.
//!
//! * Entries are owned by the tabs. The store only holds weak references, so
//!   closing the last user frees the memory at once.
//! * Two tabs asking for the same URL at the same time cause one download.
//! * A changed or expired response is downloaded again, but if its bytes turn
//!   out to be the same, the existing parsed object is used.
//! * Sites never see each other's entries. Sharing across sites would let one
//!   site measure what the user visited on another.

use crate::net::Error;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};
use url::Url;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// After a failure, tabs that waited for the same URL do not retry at once.
const RETRY_AFTER: Duration = Duration::from_secs(5);

struct Entry<T> {
    value: Weak<T>,
    hash: [u8; 32],
    fresh_until: Option<Instant>,
    failed: Option<(Instant, Error)>,
}

/// Values of one type, by URL.
pub struct Shelf<T> {
    entries: Mutex<HashMap<String, Arc<Mutex<Entry<T>>>>>,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Shelf { entries: Mutex::default() }
    }
}

/// Counters for the memory page.
#[derive(Default)]
pub struct Counters {
    /// Served without any network traffic.
    pub hits: AtomicU64,
    /// Downloaded again, but the bytes were already in memory in parsed form.
    pub same_bytes: AtomicU64,
    pub misses: AtomicU64,
}

pub struct Fetched<M> {
    pub body: Vec<u8>,
    pub fresh_for: Duration,
    /// Passed on to the constructor.
    pub meta: M,
}

impl<T> Shelf<T> {
    /// Returns the shared value for `key`, fetching and building it if needed.
    /// Holding the entry's lock while doing so makes other tabs wait for the
    /// result instead of repeating the work.
    pub fn get<M>(
        &self,
        key: &str,
        counters: &Counters,
        fetch: impl FnOnce() -> Result<Fetched<M>, Error>,
        build: impl FnOnce(Vec<u8>, M) -> Result<T, Error>,
    ) -> Result<Arc<T>, Error> {
        let entry = {
            let mut all = lock(&self.entries);
            if all.len() >= 64 && all.len().is_power_of_two() {
                // An entry that is locked is being loaded right now.
                all.retain(|_, e| e.try_lock().map_or(true, |e| e.value.strong_count() > 0));
            }
            all.entry(key.to_string())
                .or_insert_with(|| {
                    Arc::new(Mutex::new(Entry { value: Weak::new(), hash: [0; 32], fresh_until: None, failed: None }))
                })
                .clone()
        };
        let mut e = lock(&entry);
        let now = Instant::now();
        let current = e.value.upgrade();
        if let Some(v) = current.as_ref().filter(|_| e.fresh_until.is_some_and(|t| now < t)) {
            counters.hits.fetch_add(1, Ordering::Relaxed);
            return Ok(v.clone());
        }
        if let Some((at, why)) = &e.failed
            && now.duration_since(*at) < RETRY_AFTER
        {
            return Err(why.clone());
        }
        let result = fetch().and_then(|f| {
            let hash: [u8; 32] = Sha256::digest(&f.body).into();
            let fresh_until = Instant::now() + f.fresh_for;
            if let Some(v) = current.filter(|_| hash == e.hash) {
                counters.same_bytes.fetch_add(1, Ordering::Relaxed);
                return Ok((v, hash, fresh_until));
            }
            counters.misses.fetch_add(1, Ordering::Relaxed);
            Ok((Arc::new(build(f.body, f.meta)?), hash, fresh_until))
        });
        match result {
            Ok((v, hash, fresh_until)) => {
                *e = Entry { value: Arc::downgrade(&v), hash, fresh_until: Some(fresh_until), failed: None };
                Ok(v)
            }
            Err(why) => {
                e.failed = Some((Instant::now(), why.clone()));
                Err(why)
            }
        }
    }

    /// Everything that is alive right now.
    pub fn live(&self) -> Vec<Arc<T>> {
        let all: Vec<_> = lock(&self.entries).values().cloned().collect();
        all.iter().filter_map(|e| e.try_lock().ok()?.value.upgrade()).collect()
    }
}

/// The part of the store that belongs to one site.
pub struct Site {
    pub key: String,
    /// Cookies and cached files belong to this domain.
    pub partition: String,
    pub pages: Shelf<crate::page::Page>,
    pub sheets: Shelf<crate::css::sheet::Stylesheet>,
    pub images: Shelf<crate::image::ImageData>,
    pub fonts: Shelf<crate::text::FontData>,
    pub sprites: Shelf<crate::dom::Document>,
    /// Compiled JavaScript. The engine never changes it, so tabs can share it.
    pub scripts: Shelf<fastshark_js::code::Code>,
    pub habits: crate::script::habits::Habits,
    /// Icons written directly into the pages.
    pub vectors: crate::svg::Vectors,
    /// What was loaded lately for the pages, which their scripts may ask for.
    loads: Mutex<Loads>,
}

#[derive(Default)]
struct Loads {
    count: u64,
    all: VecDeque<Load>,
}

#[derive(Clone, Debug)]
pub struct Load {
    /// Counts all of the site.
    pub number: u64,
    pub page: String,
    pub url: String,
    /// What asked for it, as the standard names it.
    pub kind: &'static str,
    pub start: Instant,
    pub end: Instant,
    /// Nothing if it was here already.
    pub status: u16,
    pub size: usize,
}

impl Site {
    /// More than this is forgotten.
    const LOADS: usize = 2000;

    pub fn loaded(&self, page: &Url, url: &Url, kind: &'static str, start: Instant, (status, size): (u16, usize)) {
        if !matches!(url.scheme(), "http" | "https") {
            return;
        }
        let mut l = self.loads.lock().unwrap_or_else(PoisonError::into_inner);
        // Scripts are often loaded before somebody asks for them.
        if status == 0 && l.all.iter().any(|l| l.url == url.as_str() && l.page == page.as_str()) {
            return;
        }
        l.count += 1;
        let number = l.count;
        if l.all.len() >= Self::LOADS {
            l.all.pop_front();
        }
        let (page, url) = (page.as_str().into(), url.as_str().into());
        l.all.push_back(Load { number, page, url, kind, start, end: Instant::now(), status, size });
    }

    /// Those after the one with this number, for one page.
    pub fn loads(&self, page: &str, after: u64) -> Vec<Load> {
        let l = self.loads.lock().unwrap_or_else(PoisonError::into_inner);
        l.all.iter().rev().take_while(|l| l.number > after).filter(|l| l.page == page).cloned().collect()
    }
}

#[derive(Default)]
pub struct Store {
    sites: Mutex<HashMap<String, Weak<Site>>>,
    pub counters: Counters,
}

impl Store {
    pub fn site(&self, url: &Url) -> Arc<Site> {
        let key = site_key(url);
        let new = || {
            Arc::new(Site {
                key: key.clone(),
                partition: crate::cookies::partition(url),
                pages: Shelf::default(),
                sheets: Shelf::default(),
                images: Shelf::default(),
                fonts: Shelf::default(),
                sprites: Shelf::default(),
                scripts: Shelf::default(),
                habits: Default::default(),
                vectors: Default::default(),
                loads: Mutex::default(),
            })
        };
        let mut sites = lock(&self.sites);
        if let Some(s) = sites.get(&key).and_then(Weak::upgrade) {
            return s;
        }
        sites.retain(|_, s| s.strong_count() > 0);
        let s = new();
        sites.insert(key, Arc::downgrade(&s));
        s
    }

    pub fn live(&self) -> Vec<Arc<Site>> {
        let mut v: Vec<_> = lock(&self.sites).values().filter_map(Weak::upgrade).collect();
        v.sort_by(|a, b| a.key.cmp(&b.key));
        v
    }
}

/// Scheme and registrable domain: `https://www.youtube.com/…` and
/// `https://m.youtube.com/…` are one site, `a.github.io` and `b.github.io`
/// are two, because the public suffix list says so.
pub fn site_key(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let domain = match url.host() {
        Some(url::Host::Domain(d)) => psl::domain_str(d).unwrap_or(d),
        _ => host,
    };
    // `localhost:3000` and `localhost:8080` are usually unrelated projects.
    match url.port() {
        Some(p) => format!("{}://{domain}:{p}", url.scheme()),
        None => format!("{}://{domain}", url.scheme()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn fetched(body: &str, secs: u64) -> Result<Fetched<()>, Error> {
        Ok(Fetched { body: body.into(), fresh_for: Duration::from_secs(secs), meta: () })
    }
    fn build(b: Vec<u8>, _: ()) -> Result<String, Error> {
        String::from_utf8(b).map_err(|e| e.to_string().into())
    }

    #[test]
    fn site_keys() {
        let k = |s: &str| site_key(&Url::parse(s).expect("url"));
        assert_eq!(k("https://www.youtube.com/watch?v=1"), k("https://m.youtube.com/"));
        assert_ne!(k("https://a.github.io/"), k("https://b.github.io/"));
        assert_ne!(k("http://example.com/"), k("https://example.com/"));
        assert_ne!(k("http://localhost:1/"), k("http://localhost:2/"));
        assert_eq!(k("https://a.co.uk/"), "https://a.co.uk");
    }

    #[test]
    fn concurrent_requests_download_once() {
        let (shelf, c, n) = (Shelf::<String>::default(), Counters::default(), AtomicU32::new(0));
        let all: Vec<Arc<String>> = std::thread::scope(|s| {
            let h: Vec<_> = (0..20)
                .map(|_| {
                    s.spawn(|| {
                        let fetch = || {
                            n.fetch_add(1, Ordering::Relaxed);
                            std::thread::sleep(Duration::from_millis(50));
                            fetched("x", 60)
                        };
                        let v = shelf.get("u", &c, fetch, build).expect("value");
                        // Keep it alive until the others are done.
                        std::thread::sleep(Duration::from_millis(200));
                        v
                    })
                })
                .collect();
            h.into_iter().map(|h| h.join().expect("thread")).collect()
        });
        assert_eq!(n.load(Ordering::Relaxed), 1);
        assert!(all.iter().all(|v| Arc::ptr_eq(v, &all[0])));
    }

    #[test]
    fn stale_entries_are_compared_by_content() {
        let (shelf, c) = (Shelf::<String>::default(), Counters::default());
        let a = shelf.get("u", &c, || fetched("x", 0), build).expect("a");
        let b = shelf.get("u", &c, || fetched("x", 0), build).expect("b");
        let d = shelf.get("u", &c, || fetched("y", 0), build).expect("d");
        assert!(Arc::ptr_eq(&a, &b) && *d == "y");
        assert_eq!(c.same_bytes.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn dropping_the_last_user_frees_the_entry() {
        let (shelf, c) = (Shelf::<String>::default(), Counters::default());
        let a = shelf.get("u", &c, || fetched("x", 60), build).expect("a");
        assert_eq!(shelf.live().len(), 1);
        drop(a);
        assert_eq!(shelf.live().len(), 0);
    }

    #[test]
    fn failures_are_not_repeated_immediately() {
        let (shelf, c) = (Shelf::<String>::default(), Counters::default());
        assert!(shelf.get("u", &c, || Err(Error::Failed("down".into())), build).is_err());
        let again = shelf.get("u", &c, || fetched("x", 60), build);
        assert!(matches!(again, Err(Error::Failed(why)) if why == "down"));
    }
}
