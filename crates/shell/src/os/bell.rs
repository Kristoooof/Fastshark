//! Only one Fastshark works with a folder of settings. Whoever starts another
//! one gets a new tab in the one that is there.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

/// Longer than any list of addresses.
const MOST: usize = 64 << 10;

/// Gives a text to the one that runs, and says whether it was taken. That one
/// may just be starting, so this tries for a moment.
pub fn ring(dir: &Path, text: &str) -> bool {
    text.len() < MOST
        && (0..20).any(|n| {
            if n > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            try_to_ring(dir, text).is_ok()
        })
}

/// Reads what somebody says, and lets them know that it has come.
fn answer(mut line: impl Read + Write, call: &dyn Fn(String)) -> std::io::Result<()> {
    let mut b = vec![0; MOST];
    let mut n = 0;
    // The end is a zero, which no address has.
    while n < MOST && b[..n].last() != Some(&0) {
        match line.read(&mut b[n..])? {
            0 => return Ok(()),
            more => n += more,
        }
    }
    if let Some((0, text)) = b[..n].split_last()
        && let Ok(text) = str::from_utf8(text)
    {
        call(text.to_string());
        line.write_all(b"1")?;
    }
    Ok(())
}

fn say(mut line: impl Read + Write, text: &str) -> std::io::Result<()> {
    line.write_all(&[text.as_bytes(), b"\0"].concat())?;
    line.read_exact(&mut [0])
}

#[cfg(unix)]
fn try_to_ring(dir: &Path, text: &str) -> std::io::Result<()> {
    let line = std::os::unix::net::UnixStream::connect(dir.join("bell"))?;
    line.set_read_timeout(Some(Duration::from_secs(3)))?;
    say(line, text)
}

/// Calls with each text that others bring. The folder has to belong to this
/// program alone.
#[cfg(unix)]
pub fn listen(dir: &Path, call: impl Fn(String) + Send + 'static) {
    let path = dir.join("bell");
    // Of one that has crashed.
    let _ = std::fs::remove_file(&path);
    let Ok(bell) = std::os::unix::net::UnixListener::bind(&path) else { return };
    let serve = move || {
        for line in bell.incoming().flatten() {
            let _ = line.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = answer(line, &call);
        }
    };
    let _ = std::thread::Builder::new().name("bell".into()).stack_size(256 << 10).spawn(serve);
}

/// The name of the pipe for a folder.
#[cfg(windows)]
fn name(dir: &Path) -> String {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.into());
    let dir = dir.to_string_lossy().to_lowercase();
    // It has to be the same in the next version.
    let sum = dir.bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3));
    format!(r"\\.\pipe\fastshark-{sum:016x}")
}

#[cfg(windows)]
fn try_to_ring(dir: &Path, text: &str) -> std::io::Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    let line = std::fs::File::options().read(true).write(true).open(name(dir))?;
    // The user has just started this one, so the other may come to the front.
    // SAFETY: plain call without pointers.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    say(line, text)
}

#[cfg(windows)]
pub fn listen(dir: &Path, call: impl Fn(String) + Send + 'static) {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::*;
    let name: Vec<u16> = name(dir).encode_utf16().chain([0]).collect();
    let access = PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE;
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    // With the usual security only the same user may write, and the processes
    // of sites may not, as they are less trusted.
    // SAFETY: the name ends with a zero, and the security may be null.
    let pipe = unsafe { CreateNamedPipeW(name.as_ptr(), access, mode, 1, 4096, 4096, 0, std::ptr::null()) };
    if pipe == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: a new handle that nobody else has.
    let line = std::fs::File::from(unsafe { OwnedHandle::from_raw_handle(pipe) });
    let serve = move || {
        loop {
            let pipe = line.as_raw_handle();
            // SAFETY: a valid pipe. If somebody is there already it fails, which
            // is as good.
            unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) };
            let is_good = answer(&line, &call).is_ok();
            // SAFETY: as above.
            unsafe {
                FlushFileBuffers(pipe);
                DisconnectNamedPipe(pipe);
            }
            if !is_good {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    let _ = std::thread::Builder::new().name("bell".into()).stack_size(256 << 10).spawn(serve);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn somebody_rings() {
        let dir = std::env::temp_dir().join(format!("fastshark-bell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let (tx, rx) = channel();
        // It begins to listen a little later.
        let place = dir.clone();
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            listen(&place, move |t| drop(tx.send(t)));
        });
        assert!(ring(&dir, "http://a.example/\nhttp://b.example/ő"));
        assert!(ring(&dir, ""));
        assert_eq!(rx.recv().as_deref(), Ok("http://a.example/\nhttp://b.example/ő"));
        assert_eq!(rx.recv().as_deref(), Ok(""));
        // Too much is not even tried.
        assert!(!ring(&dir, &"a".repeat(MOST)));
        late.join().expect("thread");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nonsense_calls_nobody() {
        struct Line<'a>(&'a [u8], Vec<u8>);
        impl Read for Line<'_> {
            fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
                // A little at a time.
                let n = to.len().min(3);
                self.0.read(&mut to[..n])
            }
        }
        impl Write for Line<'_> {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.1.write(b)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        for bad in [&b"http://a"[..], b"\xFF\xFE\0", &[b'a'; MOST + 5], b""] {
            assert!(answer(Line(bad, Vec::new()), &|t| panic!("{t}")).is_ok());
        }
    }
}
