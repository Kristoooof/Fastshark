use super::{Reader, Role, Writer};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::{mm, net};
use std::fs::File;
use std::io::{IoSlice, IoSliceMut, Result};
use std::mem::MaybeUninit;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicU64;

/// Memory shared with another process.
pub struct Memory {
    file: OwnedFd,
    at: *mut u32,
    bytes: usize,
}

// SAFETY: the mapping belongs to this value alone and is not tied to a thread.
unsafe impl Send for Memory {}
// SAFETY: shared access only reads, volatile.
unsafe impl Sync for Memory {}

#[cfg(target_os = "linux")]
fn nameless(bytes: usize) -> Option<OwnedFd> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
    let f = memfd_create("fastshark", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).ok()?;
    ftruncate(&f, bytes as u64).ok()?;
    // Made shorter by the other side, reading it would end this process.
    fcntl_add_seals(&f, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL).ok()?;
    Some(f)
}

#[cfg(not(target_os = "linux"))]
fn nameless(bytes: usize) -> Option<OwnedFd> {
    use rustix::shm::{Mode, OFlags, open, unlink};
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let name = format!("/fastshark-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    let f = open(&*name, OFlags::CREATE | OFlags::EXCL | OFlags::RDWR, Mode::RUSR | Mode::WUSR).ok()?;
    let _ = unlink(&*name);
    rustix::fs::ftruncate(&f, bytes as u64).ok()?;
    Some(f)
}

impl Memory {
    pub fn new(bytes: usize) -> Option<Memory> {
        Memory::map(nameless(bytes)?, bytes)
    }

    /// One that this side writes to as well.
    pub fn both(bytes: usize) -> Option<Memory> {
        Memory::new(bytes)
    }

    /// Opens what the browser shared. It travels next to the message, so the
    /// number says nothing here.
    pub fn open(_: u64, bytes: usize) -> Option<Memory> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut extra = net::RecvAncillaryBuffer::new(&mut space);
        let mut byte = [0];
        // SAFETY: this descriptor stays open as long as the process runs.
        let out = unsafe { BorrowedFd::borrow_raw(1) };
        net::recvmsg(out, &mut [IoSliceMut::new(&mut byte)], &mut extra, net::RecvFlags::CMSG_CLOEXEC).ok()?;
        let f = extra.drain().find_map(|m| match m {
            net::RecvAncillaryMessage::ScmRights(mut f) => f.next(),
            _ => None,
        })?;
        Memory::map(f, bytes)
    }

    /// The same memory a second time, for tries within one process.
    pub fn twin(&self) -> Option<Memory> {
        Memory::map(self.file.try_clone().ok()?, self.bytes)
    }

    fn map(file: OwnedFd, bytes: usize) -> Option<Memory> {
        let access = mm::ProtFlags::READ | mm::ProtFlags::WRITE;
        // SAFETY: a new mapping at a place that the system chooses.
        let at = unsafe { mm::mmap(std::ptr::null_mut(), bytes, access, mm::MapFlags::SHARED, &file, 0) };
        Some(Memory { file, at: at.ok()?.cast(), bytes })
    }

    /// Copies pixels from position `at`.
    pub fn read(&self, at: usize, to: &mut [u32]) {
        assert!((at + to.len()) * 4 <= self.bytes);
        // SAFETY: inside of the mapping. The other side may write at the same
        // time; then a picture is torn, but any bits are a valid number.
        unsafe { std::ptr::copy_nonoverlapping(self.at.add(at).cast_const(), to.as_mut_ptr(), to.len()) }
    }

    /// Copies bytes from position `at`, as far as there are any.
    pub fn read_bytes(&self, at: usize, to: &mut Vec<u8>, n: usize) {
        to.clear();
        if at.checked_add(n).is_none_or(|end| end > self.bytes) {
            return;
        }
        to.reserve(n);
        // SAFETY: inside of the view, and there is room for so many. The other
        // side may write at the same time; any bits are a valid number.
        unsafe {
            std::ptr::copy_nonoverlapping(self.at.cast::<u8>().add(at).cast_const(), to.as_mut_ptr(), n);
            to.set_len(n);
        }
    }

    /// The other way round.
    pub fn write_bytes(&mut self, at: usize, from: &[u8]) {
        if at.checked_add(from.len()).is_some_and(|end| end <= self.bytes) {
            // SAFETY: inside of the view, which this side may write to.
            unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), self.at.cast::<u8>().add(at), from.len()) }
        }
    }

    /// Numbers that both sides may change at any time.
    pub fn numbers(&self) -> &[AtomicU64] {
        // SAFETY: the mapping has this size, is aligned to a page and lives as
        // long as the reference.
        unsafe { std::slice::from_raw_parts(self.at.cast::<AtomicU64>(), self.bytes / 8) }
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the mapping has this size and is aligned to a page. The
        // browser only reads.
        unsafe { std::slice::from_raw_parts_mut(self.at, self.bytes / 4) }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: nothing refers to the mapping any more.
        let _ = unsafe { mm::munmap(self.at.cast(), self.bytes) };
    }
}

/// A running process of a site. Dropping it ends it.
pub struct Child {
    process: std::process::Child,
    /// Descriptors go to the process this way.
    side: UnixStream,
}

pub fn spawn(program: &Path, role: Role) -> Result<(Child, Reader, Writer)> {
    let (ours, theirs) = UnixStream::pair()?;
    let mut process = Command::new(program)
        .arg(role.argument())
        .env_clear()
        // For those who work on this: `FASTSHARK_JIT_HOT` and the like.
        .envs(std::env::vars_os().filter(|v| v.0.as_encoded_bytes().starts_with(b"FASTSHARK_")))
        .stdin(Stdio::piped())
        .stdout(Stdio::from(OwnedFd::from(theirs)))
        .spawn()?;
    let to = process.stdin.take().ok_or_else(|| std::io::Error::other("nincs csővezeték"))?;
    let from = ours.try_clone()?;
    Ok((Child { process, side: ours }, Box::new(from), Box::new(to)))
}

impl Child {
    pub fn share(&self, m: &Memory) -> Option<u64> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut extra = net::SendAncillaryBuffer::new(&mut space);
        let files = [m.file.as_fd()];
        extra.push(net::SendAncillaryMessage::ScmRights(&files)).then_some(())?;
        net::sendmsg(&self.side, &[IoSlice::new(&[0])], &mut extra, net::SendFlags::empty()).ok()?;
        Some(0)
    }

    /// The system finds out by itself what is needed soon.
    pub fn hurry(&self, _: bool) {}

    pub fn id(&self) -> u32 {
        self.process.id()
    }

    pub fn kill(&mut self) {
        let _ = self.process.kill();
    }

    /// How it ended, if it did so by itself.
    pub fn end(&mut self) -> Option<String> {
        use std::os::unix::process::ExitStatusExt;
        let s = self.process.try_wait().ok()??;
        Some(s.signal().map_or_else(|| format!("kód {}", s.code().unwrap_or(-1)), |n| format!("jelzés {n}")))
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.kill();
        let _ = self.process.wait();
    }
}

/// The pipes to the browser, in a process of a site.
pub fn pipes() -> Result<(Reader, Writer)> {
    let stdin = File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let stdout = File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    Ok((Box::new(stdin), Box::new(stdout)))
}

/// Gives up all rights that a site does not need. Returns whether the system
/// enforces it from now on.
pub fn confine() -> bool {
    false
}

/// Memory of a process in bytes. Pages that several processes share count in
/// parts.
pub fn memory_of(id: u32) -> Option<usize> {
    let s = std::fs::read_to_string(format!("/proc/{id}/smaps_rollup")).ok()?;
    let kb: usize = s.lines().find(|l| l.starts_with("Pss:"))?.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Huge pages count as a whole, however little of them is in use. The first of
/// them would be taken before `main`, so this runs even earlier. The processes
/// of the sites inherit it.
#[cfg(target_os = "linux")]
#[used]
#[unsafe(link_section = ".init_array.00001")]
static NO_HUGE_PAGES: extern "C" fn() = {
    extern "C" fn off() {
        unsafe extern "C" {
            fn prctl(what: i32, ...) -> i32;
        }
        const PR_SET_THP_DISABLE: i32 = 41;
        // SAFETY: only sets a flag of this process; older systems refuse it.
        unsafe { prctl(PR_SET_THP_DISABLE, 1_usize, 0_usize, 0_usize, 0_usize) };
    }
    off
};

/// Lets the allocator keep less for later. To be called before threads start.
pub fn save_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn mallopt(what: i32, value: i32) -> i32;
        }
        const M_MMAP_THRESHOLD: i32 = -3;
        const M_ARENA_MAX: i32 = -8;
        // SAFETY: only sets numbers.
        unsafe {
            mallopt(M_ARENA_MAX, 2);
            mallopt(M_MMAP_THRESHOLD, 256 << 10);
        }
    }
}

/// Gives free memory back to the system.
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: may be called at any time from any thread.
        unsafe { malloc_trim(0) };
    }
}

/// Keeps the display on, or not any more. Only Windows has one way for all.
pub fn keep_awake(_: bool) {}

/// Game controllers are only known on Windows yet.
pub fn pad(_: u8) -> Option<fastshark_engine::pads::Pad> {
    None
}

pub fn rumble(_: u8, _: u32, _: f32, _: f32) {}

/// Programs that read the screen are only told on Windows yet, and pages know
/// that.
pub fn announce(_: isize, _: &str, _: bool) -> bool {
    false
}

/// The clock is exact anyway.
pub fn exact_clock() {}

/// Nothing forbids that here yet.
pub fn may_run_any_memory() -> bool {
    true
}

/// Whether the user wants things to move that could do without. Only Windows
/// has one place to ask.
pub fn animates() -> bool {
    true
}
