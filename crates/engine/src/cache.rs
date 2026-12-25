//! Disk cache for downloaded files. Entries are separated by the site in the
//! address bar, like everything else, so a site cannot find out from loading
//! times what was visited elsewhere.

use crate::time;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

const LIMIT: u64 = 250 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// The answer may be used without asking until then.
    pub fresh_until: i64,
    pub etag: String,
    pub last_modified: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

pub struct Cache {
    dir: PathBuf,
    written: AtomicU64,
}

/// What `Cache-Control` and its relatives say, in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub store: bool,
    /// `None` when the server did not say anything.
    pub fresh: Option<i64>,
}

pub fn policy(cache_control: &str, expires: &str, vary: &str, last_modified: &str) -> Policy {
    let mut p = Policy { store: true, fresh: None };
    let mut always_ask = false;
    for d in cache_control.split(',').map(|d| d.trim().to_ascii_lowercase()) {
        match d.as_str() {
            "no-store" => return Policy { store: false, fresh: Some(0) },
            "no-cache" => always_ask = true,
            _ => {}
        }
        if let Some(s) = d.strip_prefix("max-age=").and_then(|s| s.trim_matches('"').parse::<i64>().ok()) {
            p.fresh = Some(s.clamp(0, 365 * 86_400));
        }
    }
    if p.fresh.is_none() && !expires.is_empty() {
        p.fresh = Some(time::parse(expires).map_or(0, |e| (e - time::now()).max(0)));
    }
    if p.fresh.is_none()
        && let Some(m) = time::parse(last_modified)
    {
        // The usual guess: what has not changed for long will stay a while.
        p.fresh = Some(((time::now() - m) / 10).clamp(0, 86_400));
    }
    // Answers that depend on cookies or language have to be asked for again.
    // The requests whose answers are kept never carry an `Origin`.
    let same = |v: &str| ["", "accept-encoding", "origin"].iter().any(|k| v.eq_ignore_ascii_case(k));
    let varies = !vary.split(',').all(|v| same(v.trim()));
    if always_ask || varies {
        p.fresh = Some(0);
    }
    p
}

impl Cache {
    pub fn new(dir: PathBuf) -> Option<Cache> {
        fs::create_dir_all(&dir).ok()?;
        let c = Cache { dir, written: AtomicU64::new(0) };
        c.shrink();
        Some(c)
    }

    fn path(&self, partition: &str, url: &str) -> PathBuf {
        let hash = Sha256::digest(format!("{partition}\n{url}"));
        let name: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(name)
    }

    pub fn get(&self, partition: &str, url: &str) -> Option<Entry> {
        let path = self.path(partition, url);
        let mut f = fs::File::open(&path).ok()?;
        let mut data = Vec::new();
        f.read_to_end(&mut data).ok()?;
        // Seven lines of description, then the contents.
        let split = data.iter().enumerate().filter(|(_, b)| **b == b'\n').nth(6)?.0;
        let head = std::str::from_utf8(&data[..split]).ok()?;
        let mut lines = head.split('\n');
        // Guards against damaged files and the improbable hash collision.
        if lines.next()? != partition || lines.next()? != url {
            return None;
        }
        let length: usize = lines.next()?.parse().ok()?;
        let mut e = Entry { fresh_until: lines.next()?.parse().ok()?, ..Default::default() };
        e.etag = lines.next()?.to_string();
        e.last_modified = lines.next()?.to_string();
        e.content_type = lines.next()?.to_string();
        data.drain(..=split);
        if data.len() != length {
            return None;
        }
        e.body = data;
        // The age of the file decides what is thrown away first.
        let _ = fs::File::options().append(true).open(&path).and_then(|f| f.set_modified(SystemTime::now()));
        Some(e)
    }

    pub fn put(&self, partition: &str, url: &str, e: &Entry) {
        let fields = [partition, url, &e.etag, &e.last_modified, &e.content_type];
        if e.body.len() as u64 > LIMIT / 10 || fields.iter().any(|f| f.contains('\n')) {
            return;
        }
        let path = self.path(partition, url);
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tmp = self.dir.join(format!("{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let write = || -> std::io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            write!(
                f,
                "{partition}\n{url}\n{}\n{}\n{}\n{}\n{}\n",
                e.body.len(),
                e.fresh_until,
                e.etag,
                e.last_modified,
                e.content_type
            )?;
            f.write_all(&e.body)?;
            drop(f);
            fs::rename(&tmp, &path)
        };
        if write().is_err() {
            let _ = fs::remove_file(&tmp);
            return;
        }
        let size = e.body.len() as u64;
        if self.written.fetch_add(size, Ordering::Relaxed) + size > LIMIT / 5 {
            self.shrink();
        }
    }

    fn files(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let dir = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let one = |f: fs::DirEntry| {
            let m = f.metadata().ok().filter(|m| m.is_file())?;
            Some((f.path(), m.len(), m.modified().ok()?))
        };
        dir.filter_map(one).collect()
    }

    /// Removes the least recently used files until there is room again.
    fn shrink(&self) {
        self.written.store(0, Ordering::Relaxed);
        let mut files = self.files();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= LIMIT {
            return;
        }
        files.sort_by_key(|f| f.2);
        for (path, size, _) in files {
            if total <= LIMIT * 3 / 4 {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }

    pub fn size(&self) -> u64 {
        self.files().iter().map(|f| f.1).sum()
    }

    pub fn clear(&self) {
        self.files().iter().for_each(|f| drop(fs::remove_file(&f.0)));
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies() {
        let p = |cc: &str, vary: &str| policy(cc, "", vary, "");
        assert_eq!(p("public, max-age=60", "Accept-Encoding"), Policy { store: true, fresh: Some(60) });
        assert_eq!(p("no-store, max-age=60", ""), Policy { store: false, fresh: Some(0) });
        assert_eq!(p("no-cache", ""), Policy { store: true, fresh: Some(0) });
        assert_eq!(p("max-age=60", "Cookie"), Policy { store: true, fresh: Some(0) });
        assert_eq!(p("max-age=60", "Origin, Accept-Encoding"), Policy { store: true, fresh: Some(60) });
        assert_eq!(p("max-age=60", "Origin, Accept-Language"), Policy { store: true, fresh: Some(0) });
        assert_eq!(p("", ""), Policy { store: true, fresh: None });
        assert_eq!(policy("", "0", "", "").fresh, Some(0));
        assert_eq!(policy("", "", "", "Sun, 06 Nov 1994 08:49:37 GMT").fresh, Some(86_400));
    }

    #[test]
    fn storing() {
        let dir = std::env::temp_dir().join(format!("fastshark-cache-{}", std::process::id()));
        let c = Cache::new(dir.clone()).expect("cache");
        let e = Entry {
            fresh_until: 5,
            etag: "\"x\"".into(),
            content_type: "text/css".into(),
            body: b"a\n\nb".to_vec(),
            ..Default::default()
        };
        c.put("a.com", "https://b.com/", &e);
        assert_eq!(c.get("a.com", "https://b.com/"), Some(e.clone()));
        assert_eq!(c.get("c.com", "https://b.com/"), None);
        // A file that was cut off is ignored.
        let path = c.path("a.com", "https://b.com/");
        let full = fs::read(&path).expect("file");
        fs::write(&path, &full[..full.len() - 1]).expect("write");
        assert_eq!(c.get("a.com", "https://b.com/"), None);
        assert!(c.size() > 0);
        c.clear();
        assert_eq!(c.size(), 0);
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
