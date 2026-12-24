#![cfg(windows)]
#![allow(clippy::all)]
use std::io::{Error, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics;

fn child() {
    unsafe {
        let mut t = null_mut();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t);
        let (mut yes, mut n) = (0u32, 0u32);
        let ok = GetTokenInformation(t, TokenIsAppContainer, (&raw mut yes).cast(), 4, &mut n);
        print!("container={} ", ok != 0 && yes != 0);
        let font = std::fs::read("C:\\Windows\\Fonts\\arial.ttf").map(|b| b.len());
        print!("font={font:?} own={:?} ", std::fs::read(std::env::current_exe().unwrap()).map(|b| b.len()).map_err(|e| e.raw_os_error()));
        print!("secret={:?} ", std::fs::read(std::env::args().nth(2).unwrap()).map(|b| b.len()).map_err(|e| e.raw_os_error()));
        let a = std::env::args().nth(3).unwrap().parse().unwrap();
        print!("net={:?} ", std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_secs(2)).is_ok());
        print!("child={:?} ", std::process::Command::new("C:\\Windows\\System32\\whoami.exe").stdout(std::process::Stdio::null()).spawn().map(|_| ()).map_err(|e| e.raw_os_error()));
        let one = 1u32;
        let r = SetProcessMitigationPolicy(ProcessSystemCallDisablePolicy, (&raw const one).cast(), 4);
        print!("win32k={r} {:?} ", Error::last_os_error().raw_os_error());
        print!("metrics={}", GetSystemMetrics(0));
    }
}

fn env(names: &[&str]) -> Vec<u16> {
    let mut e = Vec::new();
    for n in names {
        if let Some(v) = std::env::var_os(n) {
            e.extend(n.encode_utf16().chain("=".encode_utf16()).chain(v.encode_wide()).chain([0]));
        }
    }
    e.extend([0, 0]);
    e
}

/// 1: container, 2: handle list, 4: mitigation, 8: child policy, 16: small environment, 32: folder,
/// 64: small environment with LOCALAPPDATA, 128: win32k off, 256: Microsoft only
fn run(v: u32, bits: &[u32], exe: &std::path::Path, secret: &str, addr: &str) -> String {
    unsafe {
        let sa = SECURITY_ATTRIBUTES { nLength: 24, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
        let (mut r, mut w) = (null_mut(), null_mut());
        CreatePipe(&mut r, &mut w, &sa, 0);
        SetHandleInformation(r, HANDLE_FLAG_INHERIT, 0);
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 4, 0, &mut size);
        let mut mem = vec![0u64; size.div_ceil(8)];
        let list = mem.as_mut_ptr().cast();
        InitializeProcThreadAttributeList(list, 4, 0, &mut size);
        let mut out = String::new();
        let mut set = |what: u32, at: *const std::ffi::c_void, n: usize| {
            if UpdateProcThreadAttribute(list, 0, what as usize, at, n, null_mut(), null()) == 0 {
                out += &format!("[attr {what:x}: {}] ", Error::last_os_error());
            }
        };
        let mut sid = null_mut();
        let auth = SID_IDENTIFIER_AUTHORITY { Value: [0, 0, 0, 0, 0, 15] };
        AllocateAndInitializeSid(&auth, 8, 2, 11, 22, 33, 44, 55, 66, 77, &mut sid);
        let caps = SECURITY_CAPABILITIES { AppContainerSid: sid, Capabilities: null_mut(), CapabilityCount: 0, Reserved: 0 };
        let handles = [w];
        if v & 1 != 0 { set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, (&raw const caps).cast(), size_of_val(&caps)); }
        if v & 2 != 0 { set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, (&raw const handles).cast(), size_of_val(&handles)); }
        let m: u64 = bits.iter().map(|b| 1u64 << b).sum();
        if v & 4 != 0 { set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, (&raw const m).cast(), 8); }
        let one = 1u32;
        if v & 8 != 0 { set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, (&raw const one).cast(), 4); }
        let small = env(if v & 64 != 0 { &["LOCALAPPDATA", "SystemDrive", "SystemRoot", "windir"] } else { &["SystemDrive", "SystemRoot", "windir"] });
        let folder: Vec<u16> = std::env::var_os("SystemRoot").unwrap().encode_wide().chain([0]).collect();
        let mut line: Vec<u16> = format!("\"{}\" child \"{secret}\" {addr}\0", exe.display()).encode_utf16().collect();
        let mut s = STARTUPINFOEXW::default();
        s.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        s.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        s.StartupInfo.hStdOutput = w;
        s.lpAttributeList = list;
        let mut p = PROCESS_INFORMATION::default();
        let e = if v & 80 != 0 { small.as_ptr().cast() } else { null() };
        let f = if v & 32 != 0 { folder.as_ptr() } else { null() };
        let mut own = null_mut();
        OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT, &mut own);
        let mut token = own;
        if v & 1024 != 0 {
            let mut t = null_mut();
            if CreateRestrictedToken(own, DISABLE_MAX_PRIVILEGE, 0, null(), 0, null(), 0, null(), &mut t) == 0 {
                out += &format!("[restricted: {}] ", Error::last_os_error());
            } else {
                token = t;
            }
        }
        if v & 512 != 0 {
            type F = unsafe extern "system" fn(*mut HANDLE, HANDLE, u32, *const [usize; 6], PSID, u32, *const u8, u32, *const HANDLE) -> i32;
            let f = GetProcAddress(GetModuleHandleW(windows_sys::w!("ntdll.dll")), c"NtCreateLowBoxToken".as_ptr().cast());
            let f: F = std::mem::transmute(f.unwrap());
            let attributes = [48usize, 0, 0, 0, 0, 0];
            let mut t = null_mut();
            let status = f(&mut t, token, TOKEN_ALL_ACCESS, &attributes, sid, 0, null(), 0, null());
            out += &format!("[lowbox {status:x}] ");
            token = t;
        }
        let ok = CreateProcessAsUserW(if v & 1536 != 0 { token } else { null_mut() }, null(), line.as_mut_ptr(), null(), null(), 1, EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, e, f, (&raw const s).cast(), &mut p);
        if ok == 0 {
            return out + &format!("CreateProcess: {}", Error::last_os_error());
        }
        CloseHandle(w);
        WaitForSingleObject(p.hProcess, 8000);
        let mut code = 0;
        GetExitCodeProcess(p.hProcess, &mut code);
        TerminateProcess(p.hProcess, 1);
        let mut text = String::new();
        let _ = std::fs::File::from_raw_handle(r).read_to_string(&mut text);
        out + &format!("exit {code:x} {text}")
    }
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("child") => return child(),
        Some("start") => {}
        _ => return, // never starts itself again by accident
    }
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let home = std::env::var("USERPROFILE").unwrap();
    let secret = format!("{home}\\titok.txt");
    std::fs::write(&secret, "x").unwrap();
    let _far = std::path::PathBuf::from(format!("{home}\\probe.exe"));
    std::fs::copy(std::env::current_exe().unwrap(), &_far).unwrap();
    println!("{}", unsafe { GetSystemMetrics(0) });
    let own = std::env::current_exe().unwrap();
    let l = 1536 + 2;
    let sets: &[(u32, &[u32])] = &[
        (l + 8, &[]), (l + 16, &[]), (l + 32, &[]), (l + 4, &[24]), (l + 4, &[32]), (l + 4, &[36]), (l + 4, &[52]),
        (l + 4, &[56]), (l + 4, &[60]), (l + 4, &[28]), (l + 4, &[44]), (l + 4, &[8, 12, 16, 20]), (l + 4, &[40]),
        (l + 56, &[]), (l + 60, &[32, 36, 52]), (l + 60, &[24, 32, 36, 52, 60]), (l + 60, &[24, 32, 36, 52, 60, 44]),
    ];
    for (v, bits) in sets {
        println!("{v:4} {v:010b} {bits:?} {}", run(*v, bits, &own, &secret, &addr));
    }
}
