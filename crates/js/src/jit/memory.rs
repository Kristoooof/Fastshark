//! Memory for machine code. It is either writable or executable, never both.

use std::ptr::NonNull;

pub struct Code {
    at: NonNull<u8>,
    bytes: usize,
}

const PAGE: usize = 4096;

impl Code {
    pub fn new(code: &[u8]) -> Option<Code> {
        let bytes = code.len().next_multiple_of(PAGE).max(PAGE);
        let at = os::reserve(bytes)?;
        // SAFETY: fresh memory of at least this size that nobody else knows.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), at.as_ptr(), code.len()) };
        let c = Code { at, bytes };
        os::seal(at, bytes).then_some(c)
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
        os::release(self.at, self.bytes);
    }
}

#[cfg(unix)]
mod os {
    use rustix::mm::{MapFlags, MprotectFlags, ProtFlags, mmap_anonymous, mprotect, munmap};
    use std::ptr::NonNull;

    pub fn reserve(bytes: usize) -> Option<NonNull<u8>> {
        // SAFETY: a new mapping at a place that the system chooses.
        let at = unsafe {
            mmap_anonymous(std::ptr::null_mut(), bytes, ProtFlags::READ | ProtFlags::WRITE, MapFlags::PRIVATE)
        };
        NonNull::new(at.ok()?.cast())
    }

    pub fn seal(at: NonNull<u8>, bytes: usize) -> bool {
        // SAFETY: the whole mapping made above.
        unsafe { mprotect(at.as_ptr().cast(), bytes, MprotectFlags::READ | MprotectFlags::EXEC) }.is_ok()
    }

    pub fn release(at: NonNull<u8>, bytes: usize) {
        // SAFETY: nobody runs or reads it any more.
        let _ = unsafe { munmap(at.as_ptr().cast(), bytes) };
    }
}

#[cfg(windows)]
mod os {
    use std::ptr::{NonNull, null};
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    pub fn reserve(bytes: usize) -> Option<NonNull<u8>> {
        // SAFETY: new memory at a place that the system chooses.
        NonNull::new(unsafe { VirtualAlloc(null(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast())
    }

    pub fn seal(at: NonNull<u8>, bytes: usize) -> bool {
        let mut old = 0;
        // SAFETY: the whole region made above.
        unsafe {
            VirtualProtect(at.as_ptr().cast(), bytes, PAGE_EXECUTE_READ, &mut old) != 0
                && FlushInstructionCache(GetCurrentProcess(), at.as_ptr().cast(), bytes) != 0
        }
    }

    pub fn release(at: NonNull<u8>, _: usize) {
        // SAFETY: nobody runs or reads it any more.
        unsafe { VirtualFree(at.as_ptr().cast(), 0, MEM_RELEASE) };
    }
}
