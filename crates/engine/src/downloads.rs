//! Files the user downloads.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use url::Url;

#[derive(Debug)]
pub struct Download {
    pub id: u64,
    pub url: Url,
    pub path: PathBuf,
    pub total: Option<u64>,
    pub done: AtomicU64,
    pub cancel: AtomicBool,
    /// Set once it ended; `Err` says why it failed.
    result: Mutex<Option<Result<(), String>>>,
}

impl Download {
    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn result(&self) -> Option<Result<(), String>> {
        self.result.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[derive(Default)]
pub struct Downloads {
    /// `None` refuses downloads, as in headless mode.
    pub dir: Option<PathBuf>,
    list: Mutex<Vec<Arc<Download>>>,
}

/// A name that is safe on every system and cannot leave the folder.
pub fn safe_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let ok = |c: char| !c.is_control() && !"<>:\"|?*\u{202E}\u{202D}\u{2066}\u{2067}".contains(c);
    let clean: String = name.chars().map(|c| if ok(c) { c } else { '_' }).collect();
    let clean = clean.trim_matches([' ', '.']);
    let stem = clean.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let digit = |s: &str| matches!(s.as_bytes(), [b'1'..=b'9']);
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem.strip_prefix("COM").or(stem.strip_prefix("LPT")).is_some_and(digit);
    let mut out = if reserved { format!("_{clean}") } else { clean.to_string() };
    while out.len() > 180 {
        // Keep the extension when a name is absurdly long.
        let cut = out.char_indices().map(|(i, _)| i).nth(out.chars().count() / 2).unwrap_or(0);
        out.remove(cut);
    }
    if out.is_empty() { "letoltes".into() } else { out }
}

/// File name from `Content-Disposition`, or from the address.
pub fn file_name(disposition: &str, url: &Url) -> String {
    let param = |key: &str| {
        let i = disposition.to_ascii_lowercase().find(key)?;
        let v = disposition[i + key.len()..].trim_start();
        Some(match v.strip_prefix('"') {
            Some(q) => q.split('"').next().unwrap_or_default(),
            None => v.split(';').next().unwrap_or_default().trim(),
        })
    };
    let decode = |s: &str| String::from_utf8_lossy(&crate::net::percent_decode(s)).into_owned();
    let extended = param("filename*=").and_then(|v| v.split_once("''")).map(|(_, v)| decode(v));
    let last = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or_default();
    let name = extended.or_else(|| param("filename=").map(str::to_string)).unwrap_or_else(|| decode(last));
    safe_name(&name)
}

/// `name.ext`, `name (1).ext`… whichever is free.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    let taken = |p: &Path| p.exists() || part(p).exists();
    let numbered = (1..10_000).map(|n| dir.join(format!("{stem} ({n}){ext}")));
    std::iter::once(dir.join(name)).chain(numbered).find(|p| !taken(p)).unwrap_or_else(|| dir.join(name))
}

/// Name of the file while it is incomplete.
fn part(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

/// Windows warns before running files with this mark.
fn mark_as_downloaded(path: &Path) {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
}

impl Downloads {
    pub fn list(&self) -> Vec<Arc<Download>> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Ends whatever is still running and gives it a moment to clean up.
    pub fn stop(&self) {
        let list = self.list();
        list.iter().for_each(|d| d.cancel.store(true, Ordering::Relaxed));
        for _ in 0..50 {
            if list.iter().all(|d| d.result().is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Saves `body` in the background and returns at once.
    pub fn start(
        &self,
        url: Url,
        name: &str,
        total: Option<u64>,
        mut body: impl Read + Send + 'static,
    ) -> Result<Arc<Download>, String> {
        let dir = self.dir.clone().ok_or("Ebben a módban nem lehet letölteni.")?;
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut list = self.list.lock().unwrap_or_else(PoisonError::into_inner);
        let path = free_path(&dir, name);
        let mut file = fs::File::options()
            .write(true)
            .create_new(true)
            .open(part(&path))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let d = Arc::new(Download {
            id: list.last().map_or(1, |d| d.id + 1),
            url,
            path,
            total,
            done: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            result: Mutex::new(None),
        });
        list.push(d.clone());
        let it = d.clone();
        let work = move || {
            let mut copy = || -> Result<(), String> {
                let mut buffer = vec![0; 64 << 10];
                loop {
                    if it.cancel.load(Ordering::Relaxed) {
                        return Err("Megszakítva".into());
                    }
                    let n = body.read(&mut buffer).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
                    it.done.fetch_add(n as u64, Ordering::Relaxed);
                }
                file.sync_all().map_err(|e| e.to_string())?;
                fs::rename(part(&it.path), &it.path).map_err(|e| e.to_string())?;
                mark_as_downloaded(&it.path);
                Ok(())
            };
            let result = copy();
            if result.is_err() {
                let _ = fs::remove_file(part(&it.path));
            }
            *it.result.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        };
        let spawned = std::thread::Builder::new().name("download".into()).spawn(work);
        spawned.map_err(|e| e.to_string())?;
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("..\\..\\a:b?.exe"), "a_b_.exe");
        assert_eq!(safe_name("con.txt"), "_con.txt");
        assert_eq!(safe_name(" .. "), "letoltes");
        assert_eq!(safe_name("kep\u{202E}gpj.exe"), "kep_gpj.exe");
        assert!(safe_name(&("á".repeat(500) + ".pdf")).ends_with(".pdf") && safe_name(&"á".repeat(500)).len() <= 180);
        let u = Url::parse("https://a.com/x/f%C3%A1jl.zip?y").expect("url");
        assert_eq!(file_name("", &u), "fájl.zip");
        assert_eq!(file_name("attachment; filename=\"a b.pdf\"; size=1", &u), "a b.pdf");
        assert_eq!(file_name("attachment; filename=x.pdf; filename*=UTF-8''%C5%B1.pdf", &u), "ű.pdf");
    }

    #[test]
    fn saving() {
        let dir = std::env::temp_dir().join(format!("fastshark-down-{}", std::process::id()));
        let d = Downloads { dir: Some(dir.clone()), ..Default::default() };
        let u = Url::parse("https://a.com/").expect("url");
        let wait = |d: &Download| {
            while d.result().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            d.result().expect("ended")
        };
        let a = d.start(u.clone(), "a.txt", None, &b"hello"[..]).expect("a");
        assert_eq!(wait(&a), Ok(()));
        let b = d.start(u.clone(), "a.txt", None, &b"again"[..]).expect("b");
        assert_eq!((wait(&b), b.name().as_str()), (Ok(()), "a (1).txt"));
        assert_eq!(fs::read(&a.path).expect("file"), b"hello");
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("gone"))
            }
        }
        let c = d.start(u, "c.txt", None, Broken).expect("c");
        assert!(wait(&c).is_err() && !c.path.exists() && !part(&c.path).exists());
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
