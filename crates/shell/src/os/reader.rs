//! Tells programs that read the screen aloud, such as Narrator or NVDA, what
//! a page wants them to say.

use std::ffi::c_void;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, IRawElementProviderSimple_Impl, NotificationKind_Other, NotificationProcessing_All,
    NotificationProcessing_ImportantAll, ProviderOptions, ProviderOptions_ServerSideProvider, UIA_PATTERN_ID,
    UIA_PROPERTY_ID,
};
use windows::core::{BOOL, BSTR, Error, HRESULT, IUnknown, Interface, Result, implement};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

/// The library for it. The program itself must not ask for it: it does not
/// start behind the walls around a site, and old systems do not know how to
/// say something.
struct Library {
    listening: unsafe extern "system" fn() -> BOOL,
    of_window: unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT,
    say: unsafe extern "system" fn(*mut c_void, i32, i32, *mut c_void, *mut c_void) -> HRESULT,
}

fn library() -> Option<&'static Library> {
    static LIBRARY: std::sync::OnceLock<Option<Library>> = std::sync::OnceLock::new();
    let load = || {
        let name: Vec<u16> = "uiautomationcore.dll\0".encode_utf16().collect();
        // SAFETY: a library of the system, only from its own folder.
        let l = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if l.is_null() {
            return None;
        }
        type Any = unsafe extern "system" fn() -> isize;
        // SAFETY: the names end in zero, and the functions look like this, says
        // the system.
        unsafe {
            Some(Library {
                listening: std::mem::transmute::<Any, unsafe extern "system" fn() -> BOOL>(GetProcAddress(
                    l,
                    c"UiaClientsAreListening".as_ptr().cast(),
                )?),
                of_window: std::mem::transmute::<Any, unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT>(
                    GetProcAddress(l, c"UiaHostProviderFromHwnd".as_ptr().cast())?,
                ),
                say: std::mem::transmute::<
                    Any,
                    unsafe extern "system" fn(*mut c_void, i32, i32, *mut c_void, *mut c_void) -> HRESULT,
                >(GetProcAddress(l, c"UiaRaiseNotificationEvent".as_ptr().cast())?),
            })
        }
    };
    LIBRARY.get_or_init(load).as_ref()
}

/// The window as the one who speaks. All else about it says the system.
#[implement(IRawElementProviderSimple)]
struct Speaker(isize);

impl IRawElementProviderSimple_Impl for Speaker_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        // There is none, which is no mistake.
        Err(Error::empty())
    }

    fn GetPropertyValue(&self, _: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(VARIANT::default())
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        let l = library().ok_or_else(Error::empty)?;
        let mut out = std::ptr::null_mut();
        // SAFETY: the system writes an object that is ours then, or nothing.
        unsafe {
            (l.of_window)(HWND(self.0 as *mut c_void), &raw mut out).ok()?;
            if out.is_null() { Err(Error::empty()) } else { Ok(IRawElementProviderSimple::from_raw(out)) }
        }
    }
}

/// Has a text said, and what is said now interrupted if it is `urgent`. To be
/// called on the thread of the window. Returns whether somebody listens.
pub fn announce(window: isize, text: &str, urgent: bool) -> bool {
    // SAFETY: only looks at a number.
    let Some(l) = library().filter(|l| window != 0 && unsafe { (l.listening)() }.as_bool()) else { return false };
    let speaker: IRawElementProviderSimple = Speaker(window).into();
    let how = if urgent { NotificationProcessing_ImportantAll } else { NotificationProcessing_All };
    let (text, id) = (BSTR::from(text), BSTR::from("ariaNotify"));
    // SAFETY: all of them live until it returns, and the system keeps copies.
    unsafe {
        let text = std::mem::transmute_copy::<BSTR, *mut c_void>(&text);
        let id = std::mem::transmute_copy::<BSTR, *mut c_void>(&id);
        (l.say)(speaker.as_raw(), NotificationKind_Other.0, how.0, text, id).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Sender, channel};
    use std::time::{Duration, Instant};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation8, IUIAutomation5, IUIAutomationElement, IUIAutomationNotificationEventHandler,
        IUIAutomationNotificationEventHandler_Impl, NotificationKind, NotificationProcessing, TreeScope_Element,
    };
    use windows::core::Ref;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    #[implement(IUIAutomationNotificationEventHandler)]
    struct Ear(Sender<(String, i32)>);

    impl IUIAutomationNotificationEventHandler_Impl for Ear_Impl {
        fn HandleNotificationEvent(
            &self,
            _: Ref<IUIAutomationElement>,
            _: NotificationKind,
            how: NotificationProcessing,
            text: &BSTR,
            _: &BSTR,
        ) -> Result<()> {
            let _ = self.0.send((text.to_string(), how.0));
            Ok(())
        }
    }

    /// What a program that reads the screen would hear.
    #[test]
    fn readers_hear_it() {
        let (class, name): (Vec<u16>, Vec<u16>) =
            ("STATIC\0".encode_utf16().collect(), "olvas\0".encode_utf16().collect());
        let none = std::ptr::null_mut();
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        // SAFETY: a plain window of a kind that the system has.
        let w = unsafe {
            CreateWindowExW(0, class.as_ptr(), name.as_ptr(), style, 0, 0, 300, 200, none, none, none, std::ptr::null())
        };
        assert!(!w.is_null());
        let window = w as isize;
        let (heard, hear) = channel();
        let (ready, is_ready) = channel();
        let (done, is_done) = channel::<()>();
        let reader = std::thread::spawn(move || {
            // SAFETY: calls to objects of the system, whose results are checked.
            let listen = || unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
                let all: IUIAutomation5 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_ALL)?;
                let e = all.ElementFromHandle(HWND(window as *mut c_void))?;
                let ear: IUIAutomationNotificationEventHandler = Ear(heard).into();
                all.AddNotificationEventHandler(&e, TreeScope_Element, None, &ear)?;
                Ok::<_, Error>((all, e, ear))
            };
            let all = listen();
            let _ = ready.send(all.as_ref().map(|_| ()).map_err(|e| e.to_string()));
            let _ = is_done.recv();
            if let Ok((all, ..)) = &all {
                // SAFETY: nobody listens after that.
                let _ = unsafe { all.RemoveAllEventHandlers() };
            }
        });
        let pump = || {
            // SAFETY: the system fills in the message before it is looked at.
            unsafe {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&raw mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&raw const m);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let start = Instant::now();
        let listens = loop {
            pump();
            if let Ok(r) = is_ready.try_recv() {
                break r;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no reader");
        };
        let mut got = Vec::new();
        if listens.is_ok() {
            assert!(announce(window, "Két új üzenet érkezett", false) && announce(window, "Elfogyott!", true));
            while got.len() < 2 && start.elapsed() < Duration::from_secs(40) {
                pump();
                got.extend(hear.try_iter());
            }
        }
        drop(done);
        while !reader.is_finished() {
            pump();
        }
        // SAFETY: it is ours.
        unsafe { DestroyWindow(w) };
        // Wine has no such reader, but real Windows does.
        if let Err(e) = listens {
            assert!(std::env::var_os("CI").is_none(), "no reader: {e}");
            return eprintln!("no reader here: {e}");
        }
        got.sort();
        assert_eq!(got, [("Elfogyott!".to_owned(), 0), ("Két új üzenet érkezett".to_owned(), 2)]);
    }
}
