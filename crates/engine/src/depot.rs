//! Files that only grow, in which pages keep their databases. A page can only
//! name them; where they are is decided here.

use crate::fast::HashMap;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// All files of one origin together.
const LIMIT: u64 = 1 << 30;
/// More than this is never read at once.
const MAX_READ: u64 = 32 << 20;
const MAX_FILES: usize = 1000;
const MAGIC: &[u8; 8] = b"FSdepot1";

#[derive(Clone, Debug, PartialEq)]
pub enum FileCall {
    Names,
    /// How long the file is; 0 if there is none.
    Length(String),
    Read {
        name: String,
        from: u64,
        length: u64,
    },
    /// Returns where the bytes begin.
    Append(String, Vec<u8>),
    /// Puts something else in the place of the whole file.
    Replace(String, Vec<u8>),
    Remove(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileAnswer {
    Names(Vec<String>),
    Bytes(Vec<u8>),
    Number(u64),
    /// No room, no permission, or a broken disk.
    Failed,
}

type Remote = Box<dyn Fn(&str, FileCall) -> FileAnswer + Send + Sync>;
type Kept = HashMap<(String, String), Vec<u8>>;

#[derive(Default)]
pub struct Depot {
    remote: Option<Remote>,
    /// Without a folder everything is gone at the end.
    folder: Option<PathBuf>,
    memory: Mutex<Kept>,
}

fn hashed(s: &str) -> String {
    Sha256::digest(s).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

impl Depot {
    pub fn remote(f: impl Fn(&str, FileCall) -> FileAnswer + Send + Sync + 'static) -> Depot {
        Depot { remote: Some(Box::new(f)), ..Default::default() }
    }

    pub fn in_folder(folder: PathBuf) -> Depot {
        Depot { folder: Some(folder), ..Default::default() }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn call(&self, origin: &str, c: FileCall) -> FileAnswer {
        if let Some(r) = &self.remote {
            return r(origin, c);
        }
        match &self.folder {
            Some(f) => on_disk(&f.join(hashed(origin)), origin, c).unwrap_or(FileAnswer::Failed),
            None => self.in_memory(origin, c),
        }
    }

    fn in_memory(&self, origin: &str, c: FileCall) -> FileAnswer {
        let mut all = self.kept();
        let used: usize = all.iter().filter(|(k, _)| k.0 == origin).map(|(_, v)| v.len()).sum();
        let key = |name: String| (origin.to_string(), name);
        // A quarter of what a disk may hold.
        let fits = |n: usize| (used + n) as u64 <= LIMIT / 4;
        match c {
            FileCall::Names => FileAnswer::Names(all.keys().filter(|k| k.0 == origin).map(|k| k.1.clone()).collect()),
            FileCall::Length(n) => FileAnswer::Number(all.get(&key(n)).map_or(0, |f| f.len() as u64)),
            FileCall::Read { name, from, length } => {
                let end = from.saturating_add(length.min(MAX_READ));
                let part = all.get(&key(name)).and_then(|f| f.get(from as usize..(end as usize).min(f.len())));
                part.map_or(FileAnswer::Failed, |p| FileAnswer::Bytes(p.to_vec()))
            }
            FileCall::Append(name, b) if fits(b.len()) => {
                let f = all.entry(key(name)).or_default();
                f.extend(b);
                FileAnswer::Number(f.len() as u64)
            }
            FileCall::Replace(name, b) if fits(b.len()) => {
                let n = b.len() as u64;
                all.insert(key(name), b);
                FileAnswer::Number(n)
            }
            FileCall::Remove(name) => {
                all.remove(&key(name));
                FileAnswer::Number(0)
            }
            _ => FileAnswer::Failed,
        }
    }

    /// Deletes everything of the origins for which `f` says so.
    pub fn clear(&self, f: impl Fn(&str) -> bool) {
        self.kept().retain(|k, _| !f(&k.0));
        let Some(folder) = &self.folder else { return };
        for e in fs::read_dir(folder).into_iter().flatten().flatten() {
            // Only folders that were made here have such a file.
            if fs::read_to_string(e.path().join("origin")).is_ok_and(|o| f(&o)) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
}

/// The name at the start of a file, and the length of all of that.
fn header(f: &mut File) -> std::io::Result<(String, u64)> {
    let mut head = [0u8; 12];
    f.read_exact(&mut head)?;
    let n = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
    if head[..8] != *MAGIC || n > 1 << 16 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut name = vec![0; n as usize];
    f.read_exact(&mut name)?;
    Ok((String::from_utf8_lossy(&name).into_owned(), 12 + u64::from(n)))
}

fn write_header(f: &mut File, name: &str) -> std::io::Result<()> {
    f.write_all(MAGIC)?;
    f.write_all(&(name.len() as u32).to_le_bytes())?;
    f.write_all(name.as_bytes())
}

fn files(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let all = fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    all.filter(|p| p.extension().is_some_and(|e| e == "db"))
}

fn on_disk(folder: &Path, origin: &str, c: FileCall) -> std::io::Result<FileAnswer> {
    let path = |name: &str| folder.join(hashed(name)).with_extension("db");
    let too_long = |name: &str| name.len() > 1 << 16;
    let has_room = |n: usize| {
        let sizes = files(folder).filter_map(|p| p.metadata().ok()).map(|m| m.len());
        let (count, used) = sizes.fold((0, 0), |(c, u), n| (c + 1, u + n));
        count < MAX_FILES && used + n as u64 <= LIMIT
    };
    let prepare = || {
        fs::create_dir_all(folder)?;
        let mark = folder.join("origin");
        if mark.exists() { Ok(()) } else { fs::write(mark, origin) }
    };
    Ok(match c {
        FileCall::Names => {
            let names = files(folder).filter_map(|p| header(&mut File::open(p).ok()?).ok());
            FileAnswer::Names(names.map(|h| h.0).collect())
        }
        FileCall::Length(name) => match File::open(path(&name)) {
            Ok(mut f) => {
                let start = header(&mut f)?.1;
                FileAnswer::Number(f.metadata()?.len().saturating_sub(start))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileAnswer::Number(0),
            Err(e) => return Err(e),
        },
        FileCall::Read { name, from, length } => {
            let mut f = File::open(path(&name))?;
            let start = header(&mut f)?.1;
            f.seek(SeekFrom::Start(start.saturating_add(from)))?;
            let mut out = Vec::new();
            f.take(length.min(MAX_READ)).read_to_end(&mut out)?;
            FileAnswer::Bytes(out)
        }
        FileCall::Append(name, b) if !too_long(&name) && has_room(b.len()) => {
            prepare()?;
            let mut f = OpenOptions::new().create(true).read(true).append(true).open(path(&name))?;
            if f.metadata()?.len() == 0 {
                write_header(&mut f, &name)?;
            }
            f.seek(SeekFrom::Start(0))?;
            let start = header(&mut f)?.1;
            f.write_all(&b)?;
            FileAnswer::Number(f.metadata()?.len().saturating_sub(start))
        }
        FileCall::Replace(name, b) if !too_long(&name) && has_room(b.len()) => {
            prepare()?;
            let (to, new) = (path(&name), folder.join(hashed(&name)).with_extension("new"));
            let mut f = File::create(&new)?;
            write_header(&mut f, &name)?;
            f.write_all(&b)?;
            f.sync_all()?;
            drop(f);
            fs::rename(new, to)?;
            FileAnswer::Number(b.len() as u64)
        }
        FileCall::Remove(name) => {
            let _ = fs::remove_file(path(&name));
            FileAnswer::Number(0)
        }
        _ => FileAnswer::Failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(d: &Depot) {
        let (o, n) = ("https://a.example", || "név/../..".to_string());
        assert_eq!(d.call(o, FileCall::Length(n())), FileAnswer::Number(0));
        assert_eq!(d.call(o, FileCall::Append(n(), b"abc".to_vec())), FileAnswer::Number(3));
        assert_eq!(d.call(o, FileCall::Append(n(), b"def".to_vec())), FileAnswer::Number(6));
        let read = |from, length| d.call(o, FileCall::Read { name: n(), from, length });
        assert_eq!(read(2, 3), FileAnswer::Bytes(b"cde".to_vec()));
        assert_eq!(read(4, u64::MAX), FileAnswer::Bytes(b"ef".to_vec()));
        assert_eq!(d.call(o, FileCall::Names), FileAnswer::Names(vec![n()]));
        assert_eq!(d.call("https://b.example", FileCall::Names), FileAnswer::Names(Vec::new()));
        assert_eq!(d.call(o, FileCall::Replace(n(), b"x".to_vec())), FileAnswer::Number(1));
        assert_eq!(d.call(o, FileCall::Length(n())), FileAnswer::Number(1));
        d.clear(|x| x == "https://b.example");
        assert_eq!(d.call(o, FileCall::Length(n())), FileAnswer::Number(1));
        d.clear(|x| x == o);
        assert_eq!(d.call(o, FileCall::Length(n())), FileAnswer::Number(0));
    }

    #[test]
    fn files_grow_and_go() {
        check(&Depot::default());
        let folder = std::env::temp_dir().join(format!("fastshark-depot-{}", std::process::id()));
        check(&Depot::in_folder(folder.clone()));
        let _ = fs::remove_dir_all(folder);
    }
}
