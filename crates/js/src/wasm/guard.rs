//! Memory whose limits the processor watches.
//!
//! Every memory with short addresses lies at the start of a stretch of
//! addresses that is larger than anything an instruction can reach. Only what
//! belongs to the memory is really there, so the machine code need not look
//! at its length: going too far is noticed by the processor, and the system
//! asks [`handler`] what to do.

use super::run::{Store, Trap};
use super::stubs;
use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, Once, PoisonError};

/// Bytes of a memory at most, and how far behind an instruction may look.
const MOST: usize = 1 << 32;
pub const BEHIND: u64 = 1 << 31;
const STRETCH: usize = MOST + BEHIND as usize + (1 << 16);

/// The content of an `ArrayBuffer`. That of a module lies in a stretch of its
/// own, which such a capacity stands for.
#[repr(transparent)]
#[derive(Default)]
pub struct Bytes(Vec<u8>);

const GUARDED: usize = 1 << 60;

impl From<Vec<u8>> for Bytes {
    fn from(v: Vec<u8>) -> Bytes {
        Bytes(v)
    }
}

impl Deref for Bytes {
    type Target = Vec<u8>;
    fn deref(&self) -> &Vec<u8> {
        &self.0
    }
}

impl DerefMut for Bytes {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        &mut self.0
    }
}

impl Drop for Bytes {
    fn drop(&mut self) {
        if self.is_guarded() {
            let v = std::mem::take(&mut self.0);
            os::release(v.as_ptr().cast_mut(), STRETCH);
            std::mem::forget(v);
        }
    }
}

impl Bytes {
    pub fn is_guarded(&self) -> bool {
        self.0.capacity() == GUARDED
    }

    /// A new memory full of zeros, or nothing if there is no room.
    pub fn guarded(n: usize) -> Option<Bytes> {
        watch();
        let at = os::reserve(STRETCH)?;
        // SAFETY: the stretch belongs to the value from now on. Nobody makes
        // it longer than by `grow`, and `drop` knows the capacity.
        let mut b = Bytes(unsafe { Vec::from_raw_parts(at.as_ptr(), 0, GUARDED) });
        b.grow(n).then_some(b)
    }

    /// More zeros at the end. The memory stays where it is.
    pub fn grow(&mut self, n: usize) -> bool {
        let (at, old) = (self.0.as_mut_ptr(), self.0.len());
        if n < old || n > MOST {
            return false;
        }
        // SAFETY: inside of the own stretch.
        if n > old && !unsafe { os::commit(at.add(old), n - old) } {
            return false;
        }
        // SAFETY: what has just come is full of zeros.
        unsafe { self.0.set_len(n) };
        true
    }

    pub fn into_vec(mut self) -> Vec<u8> {
        if self.is_guarded() { self.0.clone() } else { std::mem::take(&mut self.0) }
    }

    pub fn size(&self) -> usize {
        if self.is_guarded() { self.0.len() } else { self.0.capacity() }
    }
}

/// All machine code of modules lies in here, so that it is easy to tell
/// whether something went wrong in it.
const REGION: usize = 1 << 30;
static START: AtomicUsize = AtomicUsize::new(0);

/// Where the next piece goes, and pieces that are free again.
static ROOM: Mutex<(usize, Vec<(usize, usize)>)> = Mutex::new((0, Vec::new()));

pub struct Code {
    at: NonNull<u8>,
    bytes: usize,
}

// SAFETY: the memory belongs to the value, and nobody writes to it any more.
unsafe impl Send for Code {}
// SAFETY: as above.
unsafe impl Sync for Code {}

const PAGE: usize = if cfg!(target_os = "macos") { 16384 } else { 4096 };

impl Code {
    pub fn new(code: &[u8]) -> Option<Code> {
        let bytes = code.len().next_multiple_of(PAGE).max(PAGE);
        let at = {
            let mut room = ROOM.lock().unwrap_or_else(PoisonError::into_inner);
            if START.load(Ordering::Relaxed) == 0 {
                START.store(os::reserve(REGION)?.as_ptr() as usize, Ordering::Release);
            }
            match room.1.iter().position(|f| f.1 >= bytes) {
                Some(i) => {
                    let (at, have) = room.1.swap_remove(i);
                    if have > bytes {
                        room.1.push((at + bytes, have - bytes));
                    }
                    at
                }
                None if room.0 + bytes <= REGION => {
                    room.0 += bytes;
                    room.0 - bytes
                }
                None => return None,
            }
        };
        let at = NonNull::new((START.load(Ordering::Relaxed) + at) as *mut u8)?;
        // From here on dropping it gives the place back.
        let c = Code { at, bytes };
        // SAFETY: a piece of the region that nobody else has.
        unsafe {
            if !os::commit(at.as_ptr(), bytes) {
                return None;
            }
            std::ptr::copy_nonoverlapping(code.as_ptr(), at.as_ptr(), code.len());
        }
        crate::jit::seal(at, bytes).then_some(c)
    }

    pub fn start(&self) -> *const u8 {
        self.at.as_ptr()
    }

    pub fn size(&self) -> usize {
        self.bytes
    }
}

impl Drop for Code {
    fn drop(&mut self) {
        // SAFETY: nobody runs or reads it any more.
        unsafe { os::empty(self.at.as_ptr(), self.bytes) };
        let at = self.at.as_ptr() as usize - START.load(Ordering::Relaxed);
        ROOM.lock().unwrap_or_else(PoisonError::into_inner).1.push((at, self.bytes));
    }
}

// ---- When something goes wrong ----

thread_local! {
    /// The page whose module is running in this thread.
    static RUNNING: Cell<*mut Store> = const { Cell::new(std::ptr::null_mut()) };
}

/// Returns the one before.
pub fn run(store: *mut Store) -> *mut Store {
    RUNNING.replace(store)
}

fn watch() {
    static ONCE: Once = Once::new();
    ONCE.call_once(os::watch);
}

/// Decides whether a fault at `at` belongs to a module. Then the thread goes
/// on in [`stubs::exit`] with these two arguments.
fn judge(at: usize, memory: bool) -> Option<(usize, usize, usize)> {
    let start = START.load(Ordering::Acquire);
    let store = RUNNING.get();
    if start == 0 || !(start..start + REGION).contains(&at) || store.is_null() {
        return None;
    }
    // SAFETY: whoever set it waits for the module.
    unsafe { (*store).place = at };
    let why = if memory { Trap::Memory } else { Trap::Look };
    Some((stubs::exit as *const () as usize, store as usize, why as usize))
}

#[cfg(unix)]
mod os {
    use super::judge;
    use rustix::mm::{MapFlags, MprotectFlags, ProtFlags, mmap_anonymous, mprotect, munmap};
    use std::ptr::NonNull;

    pub fn reserve(bytes: usize) -> Option<NonNull<u8>> {
        let flags = MapFlags::PRIVATE | MapFlags::NORESERVE;
        // SAFETY: a new mapping at a place that the system chooses.
        let at = unsafe { mmap_anonymous(std::ptr::null_mut(), bytes, ProtFlags::empty(), flags) };
        NonNull::new(at.ok()?.cast())
    }

    /// # Safety
    /// It has to be a part of something reserved, in whole pages.
    pub unsafe fn commit(at: *mut u8, bytes: usize) -> bool {
        // SAFETY: as above.
        unsafe { mprotect(at.cast(), bytes, MprotectFlags::READ | MprotectFlags::WRITE) }.is_ok()
    }

    /// Gives the pages back, but not the addresses.
    ///
    /// # Safety
    /// As for `commit`, and nobody may need the content.
    pub unsafe fn empty(at: *mut u8, bytes: usize) {
        let flags = MapFlags::PRIVATE | MapFlags::NORESERVE | MapFlags::FIXED;
        // SAFETY: as above.
        let _ = unsafe { mmap_anonymous(at.cast(), bytes, ProtFlags::empty(), flags) };
    }

    pub fn release(at: *mut u8, bytes: usize) {
        // SAFETY: nobody runs or reads it any more.
        let _ = unsafe { munmap(at.cast(), bytes) };
    }

    static mut BEFORE: [libc::sigaction; 3] = [const { unsafe { std::mem::zeroed() } }; 3];
    const SIGNALS: [i32; 3] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL];

    pub fn watch() {
        // SAFETY: the handler only does what is allowed in one, and the old
        // ones are kept before it can run.
        unsafe {
            for (i, s) in SIGNALS.into_iter().enumerate() {
                let mut new: libc::sigaction = std::mem::zeroed();
                new.sa_sigaction = handler as *const () as usize;
                new.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_NODEFER;
                libc::sigemptyset(&mut new.sa_mask);
                libc::sigaction(s, &new, (&raw mut BEFORE).cast::<libc::sigaction>().add(i));
            }
        }
    }

    unsafe extern "C" fn handler(signal: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
        // SAFETY: the system gives a valid context.
        unsafe {
            if let Some((to, a, b)) = judge(place(context), signal != libc::SIGILL) {
                return go(context, to, a, b);
            }
            // Not ours: whoever was asked before.
            let i = SIGNALS.iter().position(|s| *s == signal).unwrap_or(0);
            let old = (&raw const BEFORE).cast::<libc::sigaction>().add(i);
            match (*old).sa_sigaction {
                libc::SIG_DFL | libc::SIG_IGN => {
                    // It happens again at once, and then ends the process.
                    libc::sigaction(signal, old, std::ptr::null_mut());
                }
                f if (*old).sa_flags & libc::SA_SIGINFO != 0 => {
                    let f: unsafe extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) = std::mem::transmute(f);
                    f(signal, info, context);
                }
                f => {
                    let f: unsafe extern "C" fn(i32) = std::mem::transmute(f);
                    f(signal);
                }
            }
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    unsafe fn place(c: *mut libc::c_void) -> usize {
        // SAFETY: a context of the system.
        unsafe { (*c.cast::<libc::ucontext_t>()).uc_mcontext.gregs[libc::REG_RIP as usize] as usize }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    unsafe fn go(c: *mut libc::c_void, to: usize, a: usize, b: usize) {
        // SAFETY: as above.
        let r = unsafe { &mut (*c.cast::<libc::ucontext_t>()).uc_mcontext.gregs };
        r[libc::REG_RIP as usize] = to as i64;
        r[libc::REG_RDI as usize] = a as i64;
        r[libc::REG_RSI as usize] = b as i64;
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    unsafe fn place(c: *mut libc::c_void) -> usize {
        // SAFETY: a context of the system.
        unsafe { (*c.cast::<libc::ucontext_t>()).uc_mcontext.pc as usize }
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    unsafe fn go(c: *mut libc::c_void, to: usize, a: usize, b: usize) {
        // SAFETY: as above.
        let m = unsafe { &mut (*c.cast::<libc::ucontext_t>()).uc_mcontext };
        (m.pc, m.regs[0], m.regs[1]) = (to as u64, a as u64, b as u64);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    unsafe fn place(c: *mut libc::c_void) -> usize {
        // SAFETY: a context of the system.
        unsafe { (*(*c.cast::<libc::ucontext_t>()).uc_mcontext).__ss.__pc as usize }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    unsafe fn go(c: *mut libc::c_void, to: usize, a: usize, b: usize) {
        // SAFETY: as above.
        let s = unsafe { &mut (*(*c.cast::<libc::ucontext_t>()).uc_mcontext).__ss };
        (s.__pc, s.__x[0], s.__x[1]) = (to as u64, a as u64, b as u64);
    }

    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    unsafe fn place(c: *mut libc::c_void) -> usize {
        // SAFETY: a context of the system.
        unsafe { (*(*c.cast::<libc::ucontext_t>()).uc_mcontext).__ss.__rip as usize }
    }

    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    unsafe fn go(c: *mut libc::c_void, to: usize, a: usize, b: usize) {
        // SAFETY: as above.
        let s = unsafe { &mut (*(*c.cast::<libc::ucontext_t>()).uc_mcontext).__ss };
        (s.__rip, s.__rdi, s.__rsi) = (to as u64, a as u64, b as u64);
    }
}

#[cfg(windows)]
mod os {
    use super::judge;
    use std::ptr::{NonNull, null};
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION};
    use windows_sys::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };

    pub fn reserve(bytes: usize) -> Option<NonNull<u8>> {
        // SAFETY: new addresses at a place that the system chooses.
        NonNull::new(unsafe { VirtualAlloc(null(), bytes, MEM_RESERVE, PAGE_NOACCESS) }.cast())
    }

    /// # Safety
    /// It has to be a part of something reserved, in whole pages.
    pub unsafe fn commit(at: *mut u8, bytes: usize) -> bool {
        // SAFETY: as above.
        !unsafe { VirtualAlloc(at.cast(), bytes, MEM_COMMIT, PAGE_READWRITE) }.is_null()
    }

    /// Gives the pages back, but not the addresses.
    ///
    /// # Safety
    /// As for `commit`, and nobody may need the content.
    pub unsafe fn empty(at: *mut u8, bytes: usize) {
        // SAFETY: as above.
        unsafe { VirtualFree(at.cast(), bytes, MEM_DECOMMIT) };
    }

    pub fn release(at: *mut u8, _: usize) {
        // SAFETY: nobody runs or reads it any more.
        unsafe { VirtualFree(at.cast(), 0, MEM_RELEASE) };
    }

    pub fn watch() {
        // SAFETY: the handler only changes the context that it is given.
        unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
    }

    unsafe extern "system" fn handler(e: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system gives valid addresses.
        unsafe {
            let why = (*(*e).ExceptionRecord).ExceptionCode;
            let c = &mut *(*e).ContextRecord;
            if !matches!(why, EXCEPTION_ACCESS_VIOLATION | EXCEPTION_ILLEGAL_INSTRUCTION) {
                return 0;
            }
            #[cfg(target_arch = "x86_64")]
            let at = c.Rip as usize;
            #[cfg(target_arch = "aarch64")]
            let at = c.Pc as usize;
            let Some((to, a, b)) = judge(at, why == EXCEPTION_ACCESS_VIOLATION) else { return 0 };
            #[cfg(target_arch = "x86_64")]
            {
                (c.Rip, c.Rdi, c.Rsi) = (to as u64, a as u64, b as u64);
            }
            #[cfg(target_arch = "aarch64")]
            {
                c.Pc = to as u64;
                (c.Anonymous.X[0], c.Anonymous.X[1]) = (a as u64, b as u64);
            }
            // Go on with the changed registers.
            -1
        }
    }
}
