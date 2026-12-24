use super::{Reader, SITE_PROCESS, Writer};
use std::fs::File;
use std::io::{Error, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::Security::{
    AllocateAndInitializeSid, FreeSid, GetTokenInformation, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
    SID_IDENTIFIER_AUTHORITY, TOKEN_QUERY, TokenIsAppContainer,
};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::*;

/// Memory shared with another process.
pub struct Memory {
    file: HANDLE,
    at: *mut u32,
    bytes: usize,
}

// SAFETY: the mapping belongs to this value alone and is not tied to a thread.
unsafe impl Send for Memory {}
// SAFETY: shared access only reads.
unsafe impl Sync for Memory {}

impl Memory {
    pub fn new(bytes: usize) -> Option<Memory> {
        let (high, low) = ((bytes as u64 >> 32) as u32, bytes as u32);
        // SAFETY: a new, nameless section; all pointers may be null here.
        let file = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, high, low, null()) };
        Memory::map(file, bytes, FILE_MAP_READ)
    }

    /// Opens what the browser put into the table of handles of this process.
    pub fn open(handle: u64, bytes: usize) -> Option<Memory> {
        Memory::map(handle as HANDLE, bytes, FILE_MAP_READ | FILE_MAP_WRITE)
    }

    fn map(file: HANDLE, bytes: usize, access: FILE_MAP) -> Option<Memory> {
        if file.is_null() {
            return None;
        }
        // SAFETY: a handle to a section of at least this size.
        let at = unsafe { MapViewOfFile(file, access, 0, 0, bytes) }.Value;
        if at.is_null() {
            // SAFETY: the handle is ours and not used again.
            unsafe { CloseHandle(file) };
            return None;
        }
        Some(Memory { file, at: at.cast(), bytes })
    }

    /// Copies pixels from position `at`.
    pub fn read(&self, at: usize, to: &mut [u32]) {
        assert!((at + to.len()) * 4 <= self.bytes);
        // SAFETY: inside of the view. The other side may write at the same
        // time; then a picture is torn, but any bits are a valid number.
        unsafe { std::ptr::copy_nonoverlapping(self.at.add(at).cast_const(), to.as_mut_ptr(), to.len()) }
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the view has this size and is aligned to a page. The browser
        // only reads.
        unsafe { std::slice::from_raw_parts_mut(self.at, self.bytes / 4) }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: nothing refers to the view or the handle any more.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.at.cast() });
            CloseHandle(self.file);
        }
    }
}

/// A running process of a site. Dropping it ends it.
pub struct Child {
    process: OwnedHandle,
    /// Closing it ends everything inside, also if the browser itself dies.
    _job: Option<OwnedHandle>,
    id: u32,
}

fn owned(h: HANDLE) -> OwnedHandle {
    // SAFETY: only called with handles that were just created.
    unsafe { OwnedHandle::from_raw_handle(h as RawHandle) }
}

fn raw(h: &OwnedHandle) -> HANDLE {
    use std::os::windows::io::AsRawHandle;
    h.as_raw_handle() as HANDLE
}

fn check(ok: i32) -> Result<()> {
    if ok == 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// `(read, write)`; the end for the new process can be inherited.
fn pipe(child_reads: bool) -> Result<(OwnedHandle, OwnedHandle)> {
    let (mut r, mut w) = (null_mut(), null_mut());
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: both places can take a handle.
    check(unsafe { CreatePipe(&mut r, &mut w, &security, 1 << 16) })?;
    let ends = (owned(r), owned(w));
    let ours = raw(if child_reads { &ends.1 } else { &ends.0 });
    // SAFETY: a valid handle of this process.
    check(unsafe { SetHandleInformation(ours, HANDLE_FLAG_INHERIT, 0) })?;
    Ok(ends)
}

/// One process, no windows, clipboard or settings, and the end of the browser
/// is the end of it.
fn job() -> Result<OwnedHandle> {
    // SAFETY: a nameless job with the default security.
    let j = unsafe { CreateJobObjectW(null(), null()) };
    if j.is_null() {
        return Err(Error::last_os_error());
    }
    let j = owned(j);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
            | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
            | JOB_OBJECT_UILIMIT_EXITWINDOWS
            | JOB_OBJECT_UILIMIT_GLOBALATOMS
            | JOB_OBJECT_UILIMIT_HANDLES
            | JOB_OBJECT_UILIMIT_READCLIPBOARD
            | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
            | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    };
    // SAFETY: the structures belong to the classes and have the given sizes.
    unsafe {
        check(SetInformationJobObject(
            raw(&j),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        check(SetInformationJobObject(
            raw(&j),
            JobObjectBasicUIRestrictions,
            (&raw const ui).cast(),
            size_of_val(&ui) as u32,
        ))?;
    }
    Ok(j)
}

/// An identity that owns nothing: no files, no network, no other process.
struct Container(PSID);

impl Container {
    /// Every process gets its own, so they cannot reach each other either.
    fn new() -> Option<Container> {
        let mut r = [0u8; 28];
        fastshark_engine::random(&mut r).then_some(())?;
        let n = |i: usize| u32::from_le_bytes([r[4 * i], r[4 * i + 1], r[4 * i + 2], r[4 * i + 3]]);
        // What Windows makes from the names of packages looks the same.
        let packages = SID_IDENTIFIER_AUTHORITY { Value: [0, 0, 0, 0, 0, 15] };
        let mut sid = null_mut();
        // SAFETY: eight numbers, and a place for the result.
        let ok =
            unsafe { AllocateAndInitializeSid(&packages, 8, 2, n(0), n(1), n(2), n(3), n(4), n(5), n(6), &mut sid) };
        (ok != 0 && !sid.is_null()).then_some(Container(sid))
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        // SAFETY: made by `AllocateAndInitializeSid`.
        unsafe { FreeSid(self.0) };
    }
}

/// The attribute list of a new process.
struct Attributes(Vec<u64>);

impl Attributes {
    fn new(count: u32) -> Result<Attributes> {
        let mut size = 0;
        // SAFETY: only asks for the size; the call "fails" by design.
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut list = Attributes(vec![0; size.div_ceil(8)]);
        // SAFETY: the memory has the size that was asked for.
        check(unsafe { InitializeProcThreadAttributeList(list.at(), count, 0, &mut size) })?;
        Ok(list)
    }

    fn at(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    /// `value` has to stay where it is until the process is started.
    fn set<T: ?Sized>(&mut self, what: u32, value: &T) -> Result<()> {
        let (at, size) = ((&raw const *value).cast(), size_of_val(value));
        // SAFETY: initialized above with room for all attributes.
        check(unsafe { UpdateProcThreadAttribute(self.at(), 0, what as usize, at, size, null_mut(), null()) })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: initialized in `new`.
        unsafe { DeleteProcThreadAttributeList(self.at()) };
    }
}

/// No code made at runtime, no old ways to slip something in, no programs or
/// libraries from other computers.
const MITIGATIONS: u64 = {
    const ON: u64 = 1;
    (ON << 24) // strict checks of handles
        | (ON << 32) // no input methods, hooks and the like
        | (ON << 36) // no code made at runtime
        | (ON << 52) // no libraries from other computers
        | (ON << 56) // none that untrusted programs wrote
};

pub fn spawn(program: &Path) -> Result<(Child, Reader, Writer)> {
    match Container::new() {
        Some(c) => spawn_in(program, Some(&c)).or_else(|_| spawn_in(program, None)),
        None => spawn_in(program, None),
    }
}

fn spawn_in(program: &Path, container: Option<&Container>) -> Result<(Child, Reader, Writer)> {
    let (their_in, our_out) = pipe(true)?;
    let (our_in, their_out) = pipe(false)?;
    let file: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
    // Quotes cannot be part of a file name.
    let mut line: Vec<u16> = "\"".encode_utf16().chain(program.as_os_str().encode_wide()).collect();
    line.extend(format!("\" {SITE_PROCESS}\0").encode_utf16());

    // The settings of the user are none of its business.
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut environment: Vec<u16> = Vec::new();
    for name in ["SystemDrive", "SystemRoot", "windir"] {
        if let Some(v) = std::env::var_os(name) {
            environment.extend(name.encode_utf16().chain("=".encode_utf16()).chain(v.encode_wide()).chain([0]));
        }
    }
    environment.extend([0, 0]);
    let folder: Vec<u16> = root.encode_wide().chain([0]).collect();

    let handles = [raw(&their_in), raw(&their_out)];
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: container.map_or(null_mut(), |c| c.0),
        Capabilities: null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let no_children = 1u32; // PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
    let mut list = Attributes::new(4)?;
    list.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
    if container.is_some() {
        list.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities)?;
    }
    // Old systems know only some of them; the rest still counts.
    let _ = list.set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, &MITIGATIONS);
    let _ = list.set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &no_children);

    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    start.StartupInfo.hStdInput = handles[0];
    start.StartupInfo.hStdOutput = handles[1];
    start.lpAttributeList = list.at();
    let mut made = PROCESS_INFORMATION::default();
    let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT;
    // SAFETY: all texts end in zero, and everything the list points to is
    // still alive.
    check(unsafe {
        CreateProcessW(
            file.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            flags,
            environment.as_ptr().cast(),
            folder.as_ptr(),
            (&raw const start).cast(),
            &mut made,
        )
    })?;
    let (process, thread) = (owned(made.hProcess), owned(made.hThread));
    let child = |job| Child { process, _job: job, id: made.dwProcessId };
    // It has not run a single instruction yet.
    let j = job().ok().filter(|j| {
        // SAFETY: two valid handles.
        unsafe { AssignProcessToJobObject(raw(j), made.hProcess) != 0 }
    });
    let child = child(j);
    // SAFETY: the first thread of the new process, waiting for this.
    if unsafe { ResumeThread(raw(&thread)) } == u32::MAX {
        return Err(Error::last_os_error());
    }
    Ok((child, Box::new(File::from(our_in)), Box::new(File::from(our_out))))
}

impl Child {
    pub fn share(&self, m: &Memory) -> Option<u64> {
        let mut h = null_mut();
        // SAFETY: valid handles; the result belongs to the other process.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                m.file,
                raw(&self.process),
                &mut h,
                FILE_MAP_READ | FILE_MAP_WRITE,
                0,
                0,
            )
        };
        (ok != 0).then_some(h as u64)
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn kill(&mut self) {
        // SAFETY: a handle to a process that this one started.
        unsafe { TerminateProcess(raw(&self.process), 1) };
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The pipes to the browser, in a process of a site.
pub fn pipes() -> Result<(Reader, Writer)> {
    let get = |which| {
        // SAFETY: the browser gave this process both handles, and nothing else
        // uses them.
        let h = unsafe { GetStdHandle(which) };
        if h.is_null() || h == INVALID_HANDLE_VALUE { Err(Error::last_os_error()) } else { Ok(File::from(owned(h))) }
    };
    Ok((Box::new(get(STD_INPUT_HANDLE)?), Box::new(get(STD_OUTPUT_HANDLE)?)))
}

/// The browser has set the limits already. Returns whether the system
/// enforces them.
pub fn confine() -> bool {
    let mut token = null_mut();
    // SAFETY: a place for the handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let token = owned(token);
    let (mut yes, mut size) = (0u32, 0u32);
    // SAFETY: the answer is a number of four bytes.
    let ok = unsafe { GetTokenInformation(raw(&token), TokenIsAppContainer, (&raw mut yes).cast(), 4, &mut size) };
    ok != 0 && yes != 0
}

/// Memory that belongs to a process alone, in bytes.
pub fn memory_of(id: u32) -> Option<usize> {
    // SAFETY: asks for a handle by number.
    let p = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
    if p.is_null() {
        return None;
    }
    let p = owned(p);
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&m) as u32;
    // SAFETY: the longer structure begins like the shorter one, and the size
    // tells which one it is.
    let ok = unsafe { GetProcessMemoryInfo(raw(&p), (&raw mut m).cast::<PROCESS_MEMORY_COUNTERS>(), size) };
    (ok != 0).then_some(m.PrivateUsage)
}
