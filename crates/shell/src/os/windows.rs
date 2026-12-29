use super::{Reader, Role, Writer};
use std::fs::File;
use std::io::{Error, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicU64;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2, QueryWorkingSet,
};
use windows_sys::Win32::System::SystemServices::HEAP_OPTIMIZE_RESOURCES_INFORMATION;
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
        Memory::section(bytes, FILE_MAP_READ)
    }

    fn section(bytes: usize, access: FILE_MAP) -> Option<Memory> {
        let (high, low) = ((bytes as u64 >> 32) as u32, bytes as u32);
        // SAFETY: a new, nameless section; all pointers may be null here.
        let file = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, null(), PAGE_READWRITE, high, low, null()) };
        Memory::map(file, bytes, access)
    }

    /// One that this side writes to as well.
    pub fn both(bytes: usize) -> Option<Memory> {
        Memory::section(bytes, FILE_MAP_READ | FILE_MAP_WRITE)
    }

    /// Opens what the browser put into the table of handles of this process.
    pub fn open(handle: u64, bytes: usize) -> Option<Memory> {
        Memory::map(handle as HANDLE, bytes, FILE_MAP_READ | FILE_MAP_WRITE)
    }

    /// The same memory a second time, for tries within one process.
    pub fn twin(&self) -> Option<Memory> {
        let (mut h, access) = (null_mut(), FILE_MAP_READ | FILE_MAP_WRITE);
        // SAFETY: valid handles, and a place for the new one.
        let ok = unsafe { DuplicateHandle(GetCurrentProcess(), self.file, GetCurrentProcess(), &mut h, access, 0, 0) };
        if ok == 0 { None } else { Memory::map(h, self.bytes, access) }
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

/// `NtCreateLowBoxToken`. Not in the documentation, but Chromium relies on it
/// as well. The documented way needs a registered profile with a folder on the
/// disk for every process.
type CreateLowBoxToken = unsafe extern "system" fn(
    *mut HANDLE,
    HANDLE,
    u32,
    *const OBJECT_ATTRIBUTES,
    PSID,
    u32,
    *const SID_AND_ATTRIBUTES,
    u32,
    *const HANDLE,
) -> i32;

/// An identity that owns nothing: no files, no network, no other process.
/// Every process gets its own, so they cannot reach each other either.
fn powerless_token() -> Result<OwnedHandle> {
    let wanted = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    let mut own = null_mut();
    // SAFETY: a place for the handle.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), wanted, &mut own) })?;
    let own = owned(own);
    let mut plain = null_mut();
    // SAFETY: all lists are empty.
    check(unsafe {
        CreateRestrictedToken(raw(&own), DISABLE_MAX_PRIVILEGE, 0, null(), 0, null(), 0, null(), &mut plain)
    })?;
    let plain = owned(plain);

    // SAFETY: names that end in zero.
    let create = unsafe {
        GetProcAddress(GetModuleHandleW(windows_sys::w!("ntdll.dll")), c"NtCreateLowBoxToken".as_ptr().cast())
    };
    let create = create.ok_or_else(|| Error::other("nincs NtCreateLowBoxToken"))?;
    // SAFETY: this is the type of the function with this name.
    let create: CreateLowBoxToken = unsafe { std::mem::transmute(create) };
    let mut r = [0u8; 28];
    if !fastshark_engine::random(&mut r) {
        return Err(Error::other("nincs véletlenszám"));
    }
    let n = |i: usize| u32::from_le_bytes([r[4 * i], r[4 * i + 1], r[4 * i + 2], r[4 * i + 3]]);
    // What Windows makes from the names of packages looks the same.
    let packages = SID_IDENTIFIER_AUTHORITY { Value: [0, 0, 0, 0, 0, 15] };
    let mut sid = null_mut();
    // SAFETY: eight numbers, and a place for the result.
    check(unsafe { AllocateAndInitializeSid(&packages, 8, 2, n(0), n(1), n(2), n(3), n(4), n(5), n(6), &mut sid) })?;
    let attributes = OBJECT_ATTRIBUTES { Length: size_of::<OBJECT_ATTRIBUTES>() as u32, ..Default::default() };
    let mut token = null_mut();
    // SAFETY: valid handles and pointers, no capabilities and no handles.
    let status = unsafe { create(&mut token, raw(&plain), TOKEN_ALL_ACCESS, &attributes, sid, 0, null(), 0, null()) };
    // SAFETY: made by `AllocateAndInitializeSid` and not used again.
    unsafe { FreeSid(sid) };
    if status < 0 || token.is_null() {
        return Err(Error::other(format!("NtCreateLowBoxToken: {status:x}")));
    }
    Ok(owned(token))
}

/// One of the names that every system has.
fn known(kind: WELL_KNOWN_SID_TYPE) -> Result<[u64; 9]> {
    let mut sid = [0; 9];
    let mut size = size_of_val(&sid) as u32;
    // SAFETY: room for the longest name there can be.
    check(unsafe { CreateWellKnownSid(kind, null_mut(), sid.as_mut_ptr().cast(), &mut size) })?;
    Ok(sid)
}

/// What a token says about itself. The names in it point into the result.
fn about(token: &OwnedHandle, what: TOKEN_INFORMATION_CLASS) -> Result<Vec<u64>> {
    let mut size = 0;
    // SAFETY: only asks for the size; the call "fails" by design.
    unsafe { GetTokenInformation(raw(token), what, null_mut(), 0, &mut size) };
    let mut to = vec![0u64; (size as usize).div_ceil(8).max(1)];
    let room = to.len() as u32 * 8;
    // SAFETY: the memory has the size that was asked for.
    check(unsafe { GetTokenInformation(raw(token), what, to.as_mut_ptr().cast(), room, &mut size) })?;
    Ok(to)
}

/// An identity that may change nothing of the user and has no privileges. With
/// `is_narrow` it also only reaches what every user of the machine may see, so
/// none of the user's own files.
fn limited_token(is_narrow: bool) -> Result<OwnedHandle> {
    let wanted = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    let mut own = null_mut();
    // SAFETY: a place for the handle.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), wanted, &mut own) })?;
    let own = owned(own);
    let (admins, users, all) = (known(WinBuiltinAdministratorsSid)?, known(WinBuiltinUsersSid)?, known(WinWorldSid)?);
    let (limited, low, system) = (known(WinRestrictedCodeSid)?, known(WinLowLabelSid)?, known(WinLocalSystemSid)?);
    let (session, user) = (about(&own, TokenLogonSid)?, about(&own, TokenUser)?);
    let entry = |s: *const u64| SID_AND_ATTRIBUTES { Sid: s.cast_mut().cast(), Attributes: 0 };
    // SAFETY: the system has filled both in; there is one such session.
    let (session, user) = unsafe {
        let s = &*session.as_ptr().cast::<TOKEN_GROUPS>();
        if s.GroupCount == 0 {
            return Err(Error::other("nincs munkamenet"));
        }
        (s.Groups[0].Sid, (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    };
    let without = [entry(admins.as_ptr())];
    let only = [entry(users.as_ptr()), entry(all.as_ptr()), entry(limited.as_ptr()), entry(session.cast())];
    let count = if is_narrow { only.len() as u32 } else { 0 };
    let mut token = null_mut();
    // SAFETY: lists with as many names as is said.
    check(unsafe {
        let only = if is_narrow { only.as_ptr() } else { null() };
        CreateRestrictedToken(raw(&own), DISABLE_MAX_PRIVILEGE, 1, without.as_ptr(), 0, null(), count, only, &mut token)
    })?;
    let token = owned(token);
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES { Sid: low.as_ptr().cast_mut().cast(), Attributes: 0x20 }, // SE_GROUP_INTEGRITY
    };
    // What it makes is also for itself.
    let mut list = [0u64; 64];
    let acl = list.as_mut_ptr().cast::<ACL>();
    const EVERYTHING: u32 = 0x1000_0000; // GENERIC_ALL
    // SAFETY: the list has room for three short names, and all of them live
    // until the calls are over.
    unsafe {
        check(InitializeAcl(acl, size_of_val(&list) as u32, ACL_REVISION))?;
        for sid in [user, system.as_ptr().cast_mut().cast(), limited.as_ptr().cast_mut().cast()] {
            check(AddAccessAllowedAce(acl, ACL_REVISION, EVERYTHING, sid))?;
        }
        let default = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
        let size = size_of_val(&default) as u32;
        check(SetTokenInformation(raw(&token), TokenDefaultDacl, (&raw const default).cast(), size))?;
        let size = size_of_val(&label) as u32;
        check(SetTokenInformation(raw(&token), TokenIntegrityLevel, (&raw const label).cast(), size))?;
    }
    Ok(token)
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

/// No old ways to slip something in, no programs or libraries from other
/// computers. For sites also no code made at runtime, except by a thread that
/// asks for it, as the one for scripts does for the moment it needs. What the
/// makers of graphics cards add does that, and is not signed by Microsoft.
const fn mitigations(role: Role) -> u64 {
    const ON: u64 = 1;
    let all = (ON << 32) // no input methods, hooks and the like
        | (ON << 52) // no libraries from other computers
        | (ON << 56) // none that untrusted programs wrote
        | (ON << 60); // those of the system first
    match role {
        Role::Site => {
            all | (ON << 24) // strict checks of handles
                | (3 << 36) // no code made at runtime by threads that did not ask
                | (ON << 44) // only libraries that Microsoft has signed
        }
        Role::Film | Role::Maker(_) | Role::Gpu(_) => all,
    }
}

pub fn spawn(program: &Path, role: Role) -> Result<(Child, Reader, Writer)> {
    // Without the walls it would still work; the process tells the browser,
    // and the browser the user.
    let token = match role {
        Role::Maker(3) => return spawn_as(program, role, None),
        Role::Maker(n @ 1..) | Role::Gpu(n @ 1..) => limited_token(n == 1),
        _ => powerless_token(),
    };
    let confined = token.and_then(|t| spawn_as(program, role, Some(&t)));
    confined.or_else(|e| {
        eprintln!("fastshark: a jogok korlátozása nem sikerült: {e}");
        if role != Role::Site {
            // It is only there because of the walls.
            return Err(e);
        }
        spawn_as(program, role, None)
    })
}

fn spawn_as(program: &Path, role: Role, token: Option<&OwnedHandle>) -> Result<(Child, Reader, Writer)> {
    let (their_in, our_out) = pipe(true)?;
    let (our_in, their_out) = pipe(false)?;
    let file: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
    // Quotes cannot be part of a file name.
    let mut line: Vec<u16> = "\"".encode_utf16().chain(program.as_os_str().encode_wide()).collect();
    line.extend(format!("\" {}\0", role.argument()).encode_utf16());

    // The settings of the user are none of its business.
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut environment: Vec<u16> = Vec::new();
    for name in ["SystemDrive", "SystemRoot", "windir", fastshark_engine::net::COMPATIBLE] {
        if let Some(v) = std::env::var_os(name) {
            environment.extend(name.encode_utf16().chain("=".encode_utf16()).chain(v.encode_wide()).chain([0]));
        }
    }
    environment.extend([0, 0]);
    let folder: Vec<u16> = root.encode_wide().chain([0]).collect();

    let handles = [raw(&their_in), raw(&their_out)];
    let no_children = 1u32; // PROCESS_CREATION_CHILD_PROCESS_RESTRICTED
    let mut list = Attributes::new(3)?;
    list.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
    // Old systems know only some of them; the rest still counts.
    let mitigations = mitigations(role);
    let _ = list.set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, &mitigations);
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
        CreateProcessAsUserW(
            token.map_or(null_mut(), raw),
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
    child.hurry(true);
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

    /// Somebody waits for its work. The system cannot know that, as it has no
    /// window, and may otherwise run it slowly to save power.
    pub fn hurry(&self, on: bool) {
        let how = |mask| PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: if on { mask } else { 0 },
            // Controlled, but not on: never slowly.
            StateMask: 0,
        };
        let tell = |mask| {
            let how = how(mask);
            let size = size_of_val(&how) as u32;
            // SAFETY: a handle to a process that this one started, and a
            // structure of the given size.
            unsafe {
                SetProcessInformation(raw(&self.process), ProcessPowerThrottling, (&raw const how).cast(), size) != 0
            }
        };
        // Its clock is exact as well when it asks for that. Older systems only
        // know the first, or nothing, and lose nothing.
        let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        let _ = tell(speed | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION) || tell(speed);
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn kill(&mut self) {
        // SAFETY: a handle to a process that this one started.
        unsafe { TerminateProcess(raw(&self.process), 1) };
    }

    /// How it ended, if it did so by itself.
    pub fn end(&mut self) -> Option<String> {
        let mut code = 0;
        // SAFETY: a handle to a process that this one started, and a number
        // that outlives the call.
        let ok = unsafe {
            WaitForSingleObject(raw(&self.process), 0) == 0
                && GetExitCodeProcess(raw(&self.process), &raw mut code) != 0
        };
        // Large ones are what the system says, such as 0xC0000005.
        ok.then(|| if code > 0xFFFF { format!("kód 0x{code:08X}") } else { format!("kód {code}") })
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

/// Memory that belongs to a process alone and is in use, in bytes: the number
/// of the task manager. What is only set aside does not count.
pub fn memory_of(id: u32) -> Option<usize> {
    let open = |rights| {
        // SAFETY: asks for a handle by number.
        let p = unsafe { OpenProcess(rights, 0, id) };
        (!p.is_null()).then(|| owned(p))
    };
    let p = open(PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut m = PROCESS_MEMORY_COUNTERS_EX2::default();
    let size = size_of_val(&m) as u32;
    // SAFETY: the longer structure begins like the shorter one, and the size
    // tells which one it is.
    let ok = unsafe { GetProcessMemoryInfo(raw(&p), (&raw mut m).cast::<PROCESS_MEMORY_COUNTERS>(), size) };
    if ok != 0 && m.PrivateWorkingSetSize > 0 {
        return Some(m.PrivateWorkingSetSize);
    }
    count_pages(&open(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?)
}

/// The same for systems that do not know the number.
fn count_pages(p: &OwnedHandle) -> Option<usize> {
    const SHARED: usize = 1 << 8;
    let mut pages = vec![0usize; 1 << 16];
    for _ in 0..4 {
        let size = u32::try_from(size_of_val(&*pages)).ok()?;
        // SAFETY: the system writes no more than fits. The first number is how
        // many follow.
        if unsafe { QueryWorkingSet(raw(p), pages.as_mut_ptr().cast(), size) } != 0 {
            let count = pages[0].min(pages.len() - 1);
            return Some(pages[1..=count].iter().filter(|e| **e & SHARED == 0).count() * 4096);
        }
        // Some more may come meanwhile.
        pages.resize(pages[0].max(pages.len()) * 5 / 4 + 1, 0);
    }
    None
}

/// The allocator of Windows is content with little.
pub fn save_memory() {}

/// Gives free memory back to the system.
pub fn release_memory() {
    let what = HEAP_OPTIMIZE_RESOURCES_INFORMATION { Version: 1, Flags: 0 };
    // SAFETY: the structure belongs to this class. Without a heap it means all
    // of them. Systems that do not know it do nothing.
    unsafe { HeapSetInformation(null_mut(), HeapOptimizeResources, (&raw const what).cast(), size_of_val(&what)) };
}

/// The library for game controllers. The program itself must not ask for it:
/// it does not start behind the walls around a site, and then neither would
/// the process of the site.
fn pads() -> Option<&'static Pads> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    static PADS: std::sync::OnceLock<Option<Pads>> = std::sync::OnceLock::new();
    let load = || {
        let name: Vec<u16> = "xinput1_4.dll\0".encode_utf16().collect();
        // SAFETY: a library of the system, only from its own folder.
        let l = unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if l.is_null() {
            return None;
        }
        // SAFETY: both names end in zero.
        let (state, shake) = unsafe {
            (GetProcAddress(l, c"XInputGetState".as_ptr().cast()), GetProcAddress(l, c"XInputSetState".as_ptr().cast()))
        };
        type Any = unsafe extern "system" fn() -> isize;
        // SAFETY: the functions look like this, says the system.
        let (state, shake) =
            unsafe { (std::mem::transmute::<Any, PadOf>(state?), std::mem::transmute::<Any, Shake>(shake?)) };
        Some(Pads { state, shake })
    };
    PADS.get_or_init(load).as_ref()
}

type PadOf = unsafe extern "system" fn(u32, *mut PadState) -> u32;
type Shake = unsafe extern "system" fn(u32, *const [u16; 2]) -> u32;

struct Pads {
    state: PadOf,
    shake: Shake,
}

/// `XINPUT_STATE`
#[repr(C)]
#[derive(Default)]
struct PadState {
    packet: u32,
    buttons: u16,
    triggers: [u8; 2],
    axes: [i16; 4],
}

/// The state of a game controller, if it is there.
pub fn pad(index: u8) -> Option<fastshark_engine::pads::Pad> {
    let mut s = PadState::default();
    // SAFETY: the state belongs to this function.
    if unsafe { (pads()?.state)(index.into(), &raw mut s) } != 0 {
        return None;
    }
    let PadState { buttons, triggers, axes, .. } = s;
    Some(fastshark_engine::pads::Pad { index, buttons, triggers, axes })
}

/// Lets a game controller shake for so many milliseconds.
pub fn rumble(index: u8, time: u32, strong: f32, weak: f32) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static TURN: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
    let (Some(turn), Some(pads)) = (TURN.get(usize::from(index)), pads()) else { return };
    let mine = turn.fetch_add(1, Ordering::Relaxed) + 1;
    let set = move |strong: f32, weak: f32| {
        let v = [strong, weak].map(|v| (v * 65535.0) as u16);
        // SAFETY: the numbers belong to this function.
        unsafe { (pads.shake)(index.into(), &raw const v) };
    };
    set(strong, weak);
    if time > 0 && strong + weak > 0.0 {
        let _ = std::thread::Builder::new().name("rumble".into()).stack_size(64 << 10).spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(time.into()));
            // Another one may have begun meanwhile.
            if turn.load(Ordering::Relaxed) == mine {
                set(0.0, 0.0);
            }
        });
    }
}

/// Lets waits for short times be exact.
pub fn exact_clock() {
    use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
    let _ = fastshark_engine::waiting::EXACT.set(|on| {
        // SAFETY: the smallest step that every system knows; what is asked
        // for is also given back.
        unsafe { if on { timeBeginPeriod(1) } else { timeEndPeriod(1) } };
    });
}

/// Keeps the display on, or not any more.
pub fn keep_awake(on: bool) {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    let flags = if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    // SAFETY: only changes what this thread asks of the system.
    unsafe { SetThreadExecutionState(flags) };
}

/// Whether this thread can make any memory executable without asking.
pub fn may_run_any_memory() -> bool {
    // SAFETY: new memory at a place that the system chooses, given back at
    // once.
    unsafe {
        let at = VirtualAlloc(std::ptr::null(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
        if !at.is_null() {
            VirtualFree(at, 0, MEM_RELEASE);
        }
        !at.is_null()
    }
}

/// Whether the user wants things to move that could do without.
pub fn animates() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
    let mut on = 1i32;
    // SAFETY: the answer is a number of four bytes.
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) };
    ok == 0 || on != 0
}
