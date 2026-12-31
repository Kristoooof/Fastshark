//! What survives a restart: cookies, bookmarks, history and the disk cache.

use crate::history::History;
use crate::prefs::Prefs;
use fastshark_engine::cache::Cache;
use fastshark_engine::depot::Depot;
use fastshark_engine::{Engine, Url};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub struct Bookmark {
    pub url: Url,
    pub title: String,
}

#[derive(Default)]
pub struct Profile {
    /// `None` keeps everything in memory only.
    dir: Option<PathBuf>,
    /// Held while running. A second browser window started separately has no
    /// lock and does not write cookies, or the two would overwrite each other.
    lock: Option<fs::File>,
    bookmarks: Mutex<Vec<Bookmark>>,
    history: Mutex<History>,
    prefs: Mutex<Prefs>,
    /// The tabs of the last time.
    before: Mutex<Vec<Url>>,
    /// What was written about the tabs of this time.
    tabs: Mutex<String>,
}

/// Replaces the file in one step, so a crash cannot leave half of it.
pub fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut options = fs::File::options();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600); // cookies are as good as passwords
    }
    let mut f = options.open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)
}

fn parse_bookmarks(text: &str) -> Vec<Bookmark> {
    let one = |l: &str| {
        let (url, title) = l.split_once('\t')?;
        Some(Bookmark { url: Url::parse(url).ok()?, title: title.to_string() })
    };
    text.lines().filter_map(one).collect()
}

const CRASHES: &str = "osszeomlas.txt";
const TABS: &str = "tabs.txt";
const HISTORY: &str = "history.txt";
const PREFS: &str = "settings.txt";
const MOST_TABS: usize = 200;

impl Profile {
    /// The folder with this name next to the program, if there is one: then all
    /// of it can be carried around. Otherwise the usual place of the system.
    pub fn default_dir() -> Option<PathBuf> {
        let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("fastshark-adatok")));
        beside.filter(|d| d.is_dir()).or_else(|| Some(dirs::data_local_dir()?.join("Fastshark")))
    }

    /// Whether another Fastshark works with this folder.
    pub fn is_taken(dir: &Path) -> bool {
        let lock = fs::File::options().write(true).open(dir.join("lock"));
        lock.is_ok_and(|l| matches!(l.try_lock(), Err(fs::TryLockError::WouldBlock)))
    }

    /// What the user has chosen, before anything else is there.
    pub fn prefs_in(dir: &Path) -> Prefs {
        Prefs::load(&fs::read_to_string(dir.join(PREFS)).unwrap_or_default())
    }

    /// Its folder, if no other one has it.
    pub fn own_dir(&self) -> Option<&Path> {
        self.dir.as_deref().filter(|_| self.lock.is_some())
    }

    pub fn open(dir: PathBuf, engine: &mut Engine) -> Result<Profile, String> {
        let fail = |e: std::io::Error| format!("{}: {e}", dir.display());
        fs::create_dir_all(&dir).map_err(fail)?;
        let lock = fs::File::options().write(true).create(true).truncate(false).open(dir.join("lock")).map_err(fail)?;
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap_or_default();
        engine.net.cookies.load(&read("cookies.txt"));
        engine.net.offers.load(&read("http3.txt"));
        engine.storage.load(&read("storage.txt"));
        engine.net.cache = Cache::new(dir.join("cache"));
        engine.net.downloads.dir = dirs::download_dir().or_else(|| Some(dirs::home_dir()?.join("Downloads")));
        let bookmarks = Mutex::new(parse_bookmarks(&read("bookmarks.txt")));
        let history = Mutex::new(History::load(&read(HISTORY)));
        let prefs = Mutex::new(Prefs::load(&read(PREFS)));
        let lock = lock.try_lock().is_ok().then_some(lock);
        // Two programs writing to the same files would destroy them.
        if lock.is_some() {
            engine.depot = Arc::new(Depot::in_folder(dir.join("databases")));
        }
        let before = read(TABS).lines().filter_map(|l| Url::parse(l).ok()).take(MOST_TABS).collect();
        let before = Mutex::new(before);
        Ok(Profile { dir: Some(dir), lock, bookmarks, history, prefs, before, tabs: Mutex::default() })
    }

    /// Keeps the last crashes in a file next to the cookies, so that they can
    /// be reported. It never leaves the computer by itself.
    pub fn note_crash(&self, host: &str, why: &str) {
        let Some(dir) = &self.dir else { return };
        let path = dir.join(CRASHES);
        let old = fs::read_to_string(&path).unwrap_or_default();
        let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs());
        let new = format!("{} {time} {host}: {why}", env!("CARGO_PKG_VERSION"));
        let last = old.lines().rev().take(49).collect::<Vec<_>>().into_iter().rev();
        let all: Vec<&str> = last.chain([new.as_str()]).collect();
        if let Err(e) = write(&path, &(all.join("\n") + "\n")) {
            eprintln!("fastshark: {CRASHES}: {e}");
        }
    }

    /// Writes the cookies, the history and what scripts stored, if they changed.
    pub fn save(&self, engine: &Engine) {
        let (Some(dir), Some(_)) = (&self.dir, &self.lock) else { return };
        let all = [
            ("cookies.txt", engine.net.cookies.to_save()),
            ("http3.txt", engine.net.offers.to_save()),
            ("storage.txt", engine.storage.to_save()),
            (HISTORY, self.history().unsaved()),
        ];
        for (name, text) in all {
            if let Some(text) = text
                && let Err(e) = write(&dir.join(name), &text)
            {
                eprintln!("fastshark: {name}: a mentés nem sikerült: {e}");
            }
        }
    }

    pub fn has_before(&self) -> bool {
        !self.before.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }

    /// The tabs of the last time; they are only given out once.
    pub fn take_before(&self) -> Vec<Url> {
        std::mem::take(&mut self.before.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Remembers the open tabs for the next time.
    pub fn save_tabs<'a>(&self, tabs: impl Iterator<Item = &'a Url>) {
        let (Some(dir), Some(_)) = (&self.dir, &self.lock) else { return };
        let text: String = tabs.take(MOST_TABS).map(|u| format!("{u}\n")).collect();
        let mut last = self.tabs.lock().unwrap_or_else(PoisonError::into_inner);
        // Without any tab, those of the last time are still worth more.
        if text.is_empty() || *last == text {
            return;
        }
        if let Err(e) = write(&dir.join(TABS), &text) {
            eprintln!("fastshark: {TABS}: a mentés nem sikerült: {e}");
        }
        *last = text;
    }

    pub fn history(&self) -> MutexGuard<'_, History> {
        self.history.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn prefs(&self) -> Prefs {
        *self.prefs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_prefs(&self, p: Prefs) -> Result<(), String> {
        *self.prefs.lock().unwrap_or_else(PoisonError::into_inner) = p;
        let Some(dir) = &self.dir else { return Ok(()) };
        write(&dir.join(PREFS), &p.to_text()).map_err(|e| format!("A beállítások mentése nem sikerült: {e}"))
    }

    pub fn bookmarks(&self) -> MutexGuard<'_, Vec<Bookmark>> {
        self.bookmarks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_bookmarked(&self, url: &Url) -> bool {
        self.bookmarks().iter().any(|b| b.url == *url)
    }

    /// Adds or removes a bookmark. `None` as title only removes.
    pub fn set_bookmark(&self, url: &Url, title: Option<&str>) -> Result<(), String> {
        let mut all = self.bookmarks();
        let path = self.dir.as_ref().map(|d| d.join("bookmarks.txt"));
        if let Some(Ok(text)) = path.as_ref().map(fs::read_to_string) {
            // Another browser window may have changed them.
            *all = parse_bookmarks(&text);
        }
        all.retain(|b| b.url != *url);
        if let Some(title) = title {
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            all.push(Bookmark { url: url.clone(), title });
        }
        let text: String = all.iter().map(|b| format!("{}\t{}\n", b.url, b.title)).collect();
        path.map_or(Ok(()), |p| write(&p, &text).map_err(|e| format!("A könyvjelzők mentése nem sikerült: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surviving_a_restart() {
        let dir = std::env::temp_dir().join(format!("fastshark-profile-{}", std::process::id()));
        let u = Url::parse("https://a.com/x").expect("url");
        let mut e = Engine::new(0);
        let p = Profile::open(dir.clone(), &mut e).expect("profile");
        p.set_bookmark(&u, Some("Egy\tcím\n")).expect("saved");
        e.net.cookies.set("a=1; Max-Age=1000", &u, "a.com");
        p.save(&e);
        p.save_tabs([&u, &u].into_iter());
        p.save_tabs(std::iter::empty());
        let mut second = Engine::new(0);
        let q = Profile::open(dir.clone(), &mut second).expect("profile");
        assert!(q.lock.is_none() && q.is_bookmarked(&u) && q.bookmarks()[0].title == "Egy cím");
        second.net.cookies.clear(None);
        q.save(&second); // has no effect
        drop((p, q));
        let mut third = Engine::new(0);
        let r = Profile::open(dir.clone(), &mut third).expect("profile");
        assert_eq!((r.has_before(), r.take_before(), r.has_before()), (true, vec![u.clone(), u.clone()], false));
        assert_eq!(third.net.cookies.sites(), [("a.com".to_string(), 1)]);
        r.set_bookmark(&u, None).expect("saved");
        assert!(!r.is_bookmarked(&u));
        drop(r);
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
