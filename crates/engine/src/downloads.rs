//! Files the user downloads.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

#[derive(Debug)]
pub struct Download {
    pub id: u64,
    pub url: Url,
    pub path: PathBuf,
    pub total: Option<u64>,
    pub done: AtomicU64,
    pub cancel: AtomicBool,
    /// Stops, but keeps what is there.
    pub pause: AtomicBool,
    /// Set once it ended; `Err` says why it failed.
    result: Mutex<Option<Result<(), String>>>,
    /// Asks for the rest. Away while it is in use.
    again: Mutex<Option<Again>>,
}

pub type Body = Box<dyn Read + Send>;

/// Fetches a file again from this place on. What comes may also be all of it,
/// which the second part says.
pub struct Again(Box<Ask>);

type Ask = dyn FnMut(u64) -> Result<(Body, bool), String> + Send;

impl std::fmt::Debug for Again {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Again")
    }
}

impl Again {
    pub fn new(f: impl FnMut(u64) -> Result<(Body, bool), String> + Send + 'static) -> Again {
        Again(Box::new(f))
    }
}

/// Tries without any progress until it gives up, with longer and longer waits.
const TRIES: u32 = 6;
const PAUSED: &str = "Szünetel";

impl Download {
    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn result(&self) -> Option<Result<(), String>> {
        lock(&self.result).clone()
    }

    /// Whether it has stopped and can go on.
    pub fn can_resume(&self) -> bool {
        matches!(self.result(), Some(Err(_))) && lock(&self.again).is_some() && part(&self.path).exists()
    }

    /// Whether it can be stopped for a while.
    pub fn can_pause(&self) -> bool {
        self.result().is_none() && self.total.is_some()
    }

    fn is_stopped(&self) -> Option<String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Some("Megszakítva".into());
        }
        self.pause.load(Ordering::Relaxed).then(|| PAUSED.into())
    }

    /// Waits before the next try. `false` if the user stops it.
    fn wait(&self, time: Duration) -> bool {
        let end = Instant::now() + time;
        while Instant::now() < end {
            if self.is_stopped().is_some() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    /// Copies all there is. A break is no end as long as there is a way to go on.
    fn copy(&self, file: &mut fs::File, mut body: Option<Body>, again: &mut Option<Again>) -> Result<(), String> {
        let (mut buffer, mut tries, mut why) = (vec![0; 64 << 10], 0, String::new());
        loop {
            if let Some(why) = self.is_stopped() {
                return Err(why);
            }
            let Some(b) = &mut body else {
                let Some(Again(ask)) = again.as_mut().filter(|_| tries < TRIES) else { return Err(why) };
                if tries > 0 && !self.wait(Duration::from_millis(500 << tries)) {
                    continue;
                }
                tries += 1;
                match ask(self.done.load(Ordering::Relaxed)) {
                    Ok((b, is_rest)) => {
                        if !is_rest {
                            file.set_len(0).and_then(|()| file.seek(SeekFrom::Start(0))).map_err(|e| e.to_string())?;
                            self.done.store(0, Ordering::Relaxed);
                        }
                        body = Some(b);
                    }
                    Err(e) => why = e,
                }
                continue;
            };
            match b.read(&mut buffer) {
                Ok(0) => {
                    let done = self.done.load(Ordering::Relaxed);
                    if self.total.is_none_or(|t| done >= t) {
                        return file.sync_all().map_err(|e| e.to_string());
                    }
                    (body, why) = (None, "A kapcsolat megszakadt".into());
                }
                Ok(n) => {
                    file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
                    self.done.fetch_add(n as u64, Ordering::Relaxed);
                    tries = 0;
                }
                Err(e) => (body, why) = (None, e.to_string()),
            }
        }
    }

    fn run(self: Arc<Self>, mut file: fs::File, body: Option<Body>) {
        let mut again = lock(&self.again).take();
        let copied = self.copy(&mut file, body, &mut again);
        drop(file);
        let result = copied.and_then(|()| {
            fs::rename(part(&self.path), &self.path).map_err(|e| e.to_string())?;
            mark_as_downloaded(&self.path);
            Ok(())
        });
        // What cannot go on, or should not, leaves nothing behind.
        if result.is_err() && (again.is_none() || self.cancel.load(Ordering::Relaxed)) {
            let _ = fs::remove_file(part(&self.path));
        }
        *lock(&self.again) = again;
        *lock(&self.result) = Some(result);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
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
        lock(&self.list).clone()
    }

    /// Ends whatever is still running and gives it a moment to clean up.
    pub fn stop(&self) {
        let list = self.list();
        list.iter().for_each(|d| d.cancel.store(true, Ordering::Relaxed));
        for _ in 0..50 {
            if list.iter().all(|d| d.result().is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // Nobody could go on with these later.
        list.iter().filter(|d| d.can_resume()).for_each(|d| drop(fs::remove_file(part(&d.path))));
    }

    /// Goes on with one that was stopped or has failed.
    pub fn resume(&self, id: u64) {
        let Some(d) = self.list().into_iter().find(|d| d.id == id && d.can_resume()) else { return };
        let file = fs::File::options().write(true).open(part(&d.path)).and_then(|mut f| {
            let end = f.seek(SeekFrom::End(0))?;
            Ok((f, end))
        });
        let Ok((file, end)) = file else { return };
        d.done.store(end, Ordering::Relaxed);
        d.pause.store(false, Ordering::Relaxed);
        *lock(&d.result) = None;
        let _ = std::thread::Builder::new().name("download".into()).spawn(move || d.run(file, None));
    }

    /// Saves `body` in the background and returns at once.
    pub fn start(
        &self,
        url: Url,
        name: &str,
        total: Option<u64>,
        body: impl Read + Send + 'static,
        again: Option<Again>,
    ) -> Result<Arc<Download>, String> {
        let dir = self.dir.clone().ok_or("Ebben a módban nem lehet letölteni.")?;
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut list = lock(&self.list);
        let path = free_path(&dir, name);
        let file = fs::File::options()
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
            pause: AtomicBool::new(false),
            result: Mutex::new(None),
            again: Mutex::new(again),
        });
        list.push(d.clone());
        let it = d.clone();
        let work = move || it.run(file, Some(Box::new(body)));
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
        let a = d.start(u.clone(), "a.txt", None, &b"hello"[..], None).expect("a");
        assert_eq!(wait(&a), Ok(()));
        let b = d.start(u.clone(), "a.txt", None, &b"again"[..], None).expect("b");
        assert_eq!((wait(&b), b.name().as_str()), (Ok(()), "a (1).txt"));
        assert_eq!(fs::read(&a.path).expect("file"), b"hello");
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("gone"))
            }
        }
        // The connection breaks twice; once the server only has all of it.
        let mut asked = Vec::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let again = Again::new(move |from| {
            asked.push(from);
            let _ = tx.send(from);
            match asked.len() {
                1 => Ok((Box::new((&b"cd"[..]).chain(Broken)), true)),
                2 => Err("no net".into()),
                _ => Ok((Box::new(&b"abcdefgh"[..]), false)),
            }
        });
        let r = d.start(u.clone(), "r.txt", Some(8), (&b"ab"[..]).chain(Broken), Some(again)).expect("r");
        assert_eq!((wait(&r), rx.try_iter().collect::<Vec<_>>()), (Ok(()), vec![2, 4, 4]));
        assert_eq!((fs::read(&r.path).expect("file"), r.can_resume()), (b"abcdefgh".to_vec(), false));
        // The user stops it for a while.
        struct Slow(u8);
        impl Read for Slow {
            fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(Duration::from_millis(5));
                to[0] = self.0;
                Ok(1)
            }
        }
        let rest = Again::new(|from| Ok((Box::new(Slow(b'y').take(90 - from)), true)));
        let p = d.start(u.clone(), "p.txt", Some(90), Slow(b'x').take(90), Some(rest)).expect("p");
        std::thread::sleep(Duration::from_millis(60));
        p.pause.store(true, Ordering::Relaxed);
        assert!(wait(&p).is_err() && p.can_resume() && !p.path.exists());
        d.resume(p.id);
        assert_eq!(wait(&p), Ok(()));
        let all = fs::read(&p.path).expect("file");
        assert!(all.len() == 90 && all[0] == b'x' && all[89] == b'y');
        let c = d.start(u, "c.txt", None, Broken, None).expect("c");
        assert!(wait(&c).is_err() && !c.path.exists() && !part(&c.path).exists());
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
