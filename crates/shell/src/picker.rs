//! Lets the user choose files for a page. The page only ever learns of what
//! was chosen: names without folders, and what is in the files.

use crate::proto::Given;
use crate::wire::Blob;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// All files of one choice together; they travel in one message.
const MOST: u64 = 400 << 20;

/// Media types of names that end like this.
const KINDS: &[(&str, &str)] = &[
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("png", "image/png"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("avif", "image/avif"),
    ("svg", "image/svg+xml"),
    ("bmp", "image/bmp"),
    ("ico", "image/x-icon"),
    ("heic", "image/heic"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("mp4", "video/mp4"),
    ("m4v", "video/x-m4v"),
    ("webm", "video/webm"),
    ("mov", "video/quicktime"),
    ("mkv", "video/x-matroska"),
    ("avi", "video/x-msvideo"),
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/x-m4a"),
    ("aac", "audio/aac"),
    ("wav", "audio/wav"),
    ("ogg", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("flac", "audio/flac"),
    ("txt", "text/plain"),
    ("html", "text/html"),
    ("htm", "text/html"),
    ("css", "text/css"),
    ("csv", "text/csv"),
    ("js", "text/javascript"),
    ("md", "text/markdown"),
    ("xml", "text/xml"),
    ("json", "application/json"),
    ("pdf", "application/pdf"),
    ("zip", "application/zip"),
    ("gz", "application/gzip"),
    ("rtf", "application/rtf"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
];

fn kind_of(path: &Path) -> &'static str {
    let end = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    KINDS.iter().find(|(e, _)| *e == end).map_or("", |(_, k)| k)
}

/// The endings of the names that a page would like, from its `accept`.
/// Empty for all.
fn endings(accept: &str) -> Vec<String> {
    let mut out = Vec::new();
    for a in accept.split(',').map(|a| a.trim().to_ascii_lowercase()).filter(|a| !a.is_empty()).take(50) {
        if let Some(end) = a.strip_prefix('.') {
            // Nothing that means more to the system than letters.
            if !end.is_empty() && end.len() < 12 && end.chars().all(char::is_alphanumeric) {
                out.push(end.to_string());
            }
            continue;
        }
        let matches = |k: &str| a.strip_suffix('*').map_or(k == a, |start| k.starts_with(start));
        let known: Vec<_> = KINDS.iter().filter(|(_, k)| matches(k)).map(|(e, _)| e.to_string()).collect();
        if known.is_empty() {
            return Vec::new();
        }
        out.extend(known);
    }
    out.dedup();
    out
}

fn read(path: &Path) -> std::io::Result<Given> {
    let about = std::fs::metadata(path)?;
    let since = about.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok());
    Ok(Given {
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        kind: kind_of(path).into(),
        modified: since.map_or(0, |d| d.as_millis() as u64),
        bytes: Blob(std::fs::read(path)?),
    })
}

/// Asks, and waits for the answer. `Err` is for the user.
pub fn choose(accept: &str, many: bool, window: isize) -> Result<Vec<Given>, String> {
    read_all(&ask(&endings(accept), many, window))
}

/// Reads what the user has chosen, or dropped on the page.
pub fn read_all(paths: &[PathBuf]) -> Result<Vec<Given>, String> {
    let size = |p: &PathBuf| std::fs::metadata(p).map_or(0, |m| m.len());
    if paths.iter().map(size).sum::<u64>() > MOST {
        return Err(format!("Egyszerre legfeljebb {} MB adható át egy oldalnak.", MOST >> 20));
    }
    paths.iter().map(|p| read(p).map_err(|e| format!("{}: {e}", p.display()))).collect()
}

/// Where the mouse is on the screen. While something is dragged from another
/// program, the window does not hear of it.
pub fn mouse() -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        // SAFETY: it only writes to the point.
        if unsafe { GetCursorPos(&mut p) } != 0 {
            return Some((p.x, p.y));
        }
    }
    None
}

#[cfg(windows)]
fn ask(endings: &[String], many: bool, window: isize) -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let mut filter = Vec::new();
    if !endings.is_empty() {
        let all: Vec<String> = endings.iter().map(|e| format!("*.{e}")).collect();
        filter.extend(wide("Megfelelő fájlok\0"));
        filter.extend(wide(&all.join(";")));
        filter.push(0);
    }
    filter.extend(wide("Minden fájl\0*.*\0\0"));
    let mut names = vec![0u16; 1 << 16];
    // SAFETY: all of it is numbers and pointers, for which zero is fine.
    let mut o: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    o.hwndOwner = window as _;
    o.lpstrFilter = filter.as_ptr();
    o.lpstrFile = names.as_mut_ptr();
    o.nMaxFile = names.len() as u32;
    o.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    if many {
        o.Flags |= OFN_ALLOWMULTISELECT;
    }
    // SAFETY: the structure and what it points to live until this returns.
    if unsafe { GetOpenFileNameW(&mut o) } == 0 {
        return Vec::new();
    }
    // One path, or a folder and the names in it.
    let parts: Vec<std::ffi::OsString> =
        names.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(std::ffi::OsString::from_wide).collect();
    match &parts[..] {
        [one] => vec![one.into()],
        [folder, names @ ..] => names.iter().map(|n| Path::new(folder).join(n)).collect(),
        [] => Vec::new(),
    }
}

#[cfg(not(windows))]
fn ask(endings: &[String], many: bool, _: isize) -> Vec<PathBuf> {
    use std::process::Command;
    let mut c;
    if cfg!(target_os = "macos") {
        let kinds: Vec<String> = endings.iter().map(|e| format!("\"{e}\"")).collect();
        let of = if kinds.is_empty() { String::new() } else { format!(" of type {{{}}}", kinds.join(",")) };
        let several = if many { " with multiple selections allowed" } else { "" };
        c = Command::new("osascript");
        c.args(["-e", &format!("set l to (choose file{of}{several}) as list"), "-e", "set r to \"\""]);
        c.args(["-e", "repeat with f in l", "-e", "set r to r & POSIX path of f & linefeed", "-e", "end repeat"]);
        c.args(["-e", "return r"]);
    } else {
        c = Command::new("zenity");
        c.args(["--file-selection", "--separator=\n"]);
        if many {
            c.arg("--multiple");
        }
        if !endings.is_empty() {
            let all: Vec<String> = endings.iter().map(|e| format!("*.{e}")).collect();
            c.arg(format!("--file-filter=Megfelelő fájlok | {}", all.join(" ")));
            c.arg("--file-filter=Minden fájl | *");
        }
    }
    let Ok(out) = c.output() else { return Vec::new() };
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(kind_of(Path::new("/a/B.JPEG")), "image/jpeg");
        assert_eq!(kind_of(Path::new("x")), "");
        assert_eq!(endings(".pdf, .DOC"), ["pdf", "doc"]);
        assert!(endings("image/*").contains(&"png".to_string()));
        assert_eq!(endings("application/pdf"), ["pdf"]);
        // What is not known must not hide anything.
        assert!(endings(".a,strange/thing").is_empty() && endings("").is_empty());
        assert!(endings(".;*|x,.a b").is_empty());
    }

    #[test]
    fn reading() {
        let p = std::env::temp_dir().join(format!("fastshark-{}.txt", std::process::id()));
        std::fs::write(&p, "alma").expect("written");
        let f = read(&p).expect("a file");
        std::fs::remove_file(&p).expect("removed");
        assert_eq!((f.kind.as_str(), &f.bytes.0[..], f.name.contains('/')), ("text/plain", &b"alma"[..], false));
        assert!(f.modified > 1_600_000_000_000 && read(&p).is_err());
    }
}
