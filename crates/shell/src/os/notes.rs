//! Notifications as the system shows them. On Windows each one has a small sign
//! next to the clock as long as it is there.

use crate::notes::What;
use fastshark_engine::capture::Note;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub type Tell = Arc<dyn Fn(What) + Send + Sync>;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Shows one from this site. Its number, or nothing if the system cannot do it.
pub fn show(note: &Note, who: &str, tell: Tell) -> Option<u64> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if crate::capture::pretends() {
        // Somebody who clicks on everything.
        let act = move || {
            for w in [What::Shown, What::Clicked, What::Closed] {
                std::thread::sleep(std::time::Duration::from_millis(100));
                tell(w);
            }
        };
        return std::thread::Builder::new().name("notes".into()).spawn(act).ok().map(|_| id);
    }
    #[cfg(windows)]
    return tray::show(id, note, who, tell).then_some(id);
    #[cfg(not(windows))]
    {
        let _ = (note, who, tell);
        None
    }
}

pub fn close(id: u64) {
    #[cfg(windows)]
    tray::close(id);
    #[cfg(not(windows))]
    let _ = id;
}

#[cfg(windows)]
mod tray {
    use super::{Tell, What};
    use fastshark_engine::capture::Note;
    use fastshark_engine::script::notes::ICON;
    use std::collections::HashMap;
    use std::ptr::{null, null_mut};
    use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// Something happened to one of ours.
    const NEWS: u32 = WM_APP + 1;
    /// There is something to show or to take away.
    const WORK: u32 = WM_APP + 2;

    enum Order {
        Show(Box<(u32, Note, String, Tell)>),
        Close(u32),
    }

    static ORDERS: Mutex<Vec<Order>> = Mutex::new(Vec::new());
    /// The window that hears of them; 0 if there is none.
    static WINDOW: OnceLock<isize> = OnceLock::new();

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct Shown {
        tell: Tell,
        icon: HICON,
    }

    thread_local! {
        static SHOWN: std::cell::RefCell<HashMap<u32, Shown>> = Default::default();
    }

    pub fn show(id: u64, note: &Note, who: &str, tell: Tell) -> bool {
        order(Order::Show(Box::new((id as u32, note.clone(), who.into(), tell))))
    }

    pub fn close(id: u64) {
        order(Order::Close(id as u32));
    }

    fn order(o: Order) -> bool {
        let window = *WINDOW.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            let run = move || run(&tx);
            let ok = std::thread::Builder::new().name("notes".into()).stack_size(512 << 10).spawn(run).is_ok();
            if ok { rx.recv().unwrap_or(0) } else { 0 }
        });
        if window == 0 {
            return false;
        }
        lock(&ORDERS).push(o);
        // SAFETY: only a message without any pointers.
        unsafe { PostMessageW(window as HWND, WORK, 0, 0) != 0 }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// Puts a text into a field of the system, which has to end with a zero.
    fn put(to: &mut [u16], s: &str) {
        let most = to.len() - 1;
        let mut n = 0;
        for c in s.chars() {
            if n + c.len_utf16() > most {
                break;
            }
            n += c.encode_utf16(&mut to[n..]).len();
        }
        to[n] = 0;
    }

    fn run(ready: &std::sync::mpsc::Sender<isize>) {
        let name = wide("FastsharkNotes");
        // SAFETY: the class and the window belong to this thread, and all texts
        // live longer than the calls.
        unsafe {
            let own = GetModuleHandleW(null());
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(hear),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: own,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: name.as_ptr(),
            };
            RegisterClassW(&raw const class);
            let style = WS_OVERLAPPED;
            let w = CreateWindowExW(
                0,
                name.as_ptr(),
                name.as_ptr(),
                style,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                own,
                null(),
            );
            let _ = ready.send(w as isize);
            if w.is_null() {
                return;
            }
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&raw mut m, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&raw const m);
            }
        }
    }

    fn data(w: HWND, id: u32) -> NOTIFYICONDATAW {
        // SAFETY: only numbers and texts, for which zero is good.
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        (d.hWnd, d.uID) = (w, id);
        d
    }

    /// A picture of the system from straight RGBA.
    fn icon(rgba: &[u8]) -> HICON {
        let pixels: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|[r, g, b, a]| [*b, *g, *r, *a]).collect();
        let side = ICON as i32;
        let mask = vec![0u8; (ICON * ICON / 8) as usize];
        // SAFETY: both have as many bytes as their size says. The system copies
        // them.
        unsafe {
            let color = CreateBitmap(side, side, 1, 32, pixels.as_ptr().cast());
            let mask = CreateBitmap(side, side, 1, 1, mask.as_ptr().cast());
            let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&raw const info);
            DeleteObject(color);
            DeleteObject(mask);
            icon
        }
    }

    fn begin(w: HWND, id: u32, note: &Note, who: &str, tell: Tell) {
        let own = note.icon.as_ref().filter(|b| b.len() == (ICON * ICON * 4) as usize).map(|b| icon(b));
        let own = own.unwrap_or(null_mut());
        let mut d = data(w, id);
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO | NIF_SHOWTIP;
        d.uCallbackMessage = NEWS;
        // SAFETY: the first one belongs to the program, as `build.rs` puts it in,
        // the other one always exists.
        d.hIcon = unsafe {
            let program = LoadIconW(GetModuleHandleW(null()), std::ptr::without_provenance(1));
            if program.is_null() { LoadIconW(null_mut(), IDI_APPLICATION) } else { program }
        };
        put(&mut d.szTip, &format!("{who} – Fastshark"));
        put(&mut d.szInfoTitle, &note.title);
        // The site is always said, and an empty text would show nothing.
        let body = if note.body.is_empty() { who.to_string() } else { format!("{}\n{who}", short(&note.body, 200)) };
        put(&mut d.szInfo, &body);
        d.dwInfoFlags = if own.is_null() { NIIF_INFO } else { NIIF_USER | NIIF_LARGE_ICON };
        if note.silent {
            d.dwInfoFlags |= NIIF_NOSOUND;
        }
        d.hBalloonIcon = own;
        // SAFETY: the structure is whole, and the window belongs to this thread.
        let ok = unsafe {
            let ok = Shell_NotifyIconW(NIM_ADD, &raw const d) != 0;
            d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &raw const d);
            ok
        };
        if !ok {
            // SAFETY: made above, and used by nobody else.
            unsafe { DestroyIcon(own) };
            return tell(What::Failed);
        }
        tell(What::Shown);
        SHOWN.with_borrow_mut(|l| l.insert(id, Shown { tell, icon: own }));
    }

    fn short(s: &str, most: usize) -> String {
        s.chars().take(most).collect()
    }

    fn end(w: HWND, id: u32) -> Option<Tell> {
        let old = SHOWN.with_borrow_mut(|l| l.remove(&id))?;
        // SAFETY: it is ours, and the picture is not used after that.
        unsafe {
            let d = data(w, id);
            Shell_NotifyIconW(NIM_DELETE, &raw const d);
            DestroyIcon(old.icon);
        }
        Some(old.tell)
    }

    extern "system" fn hear(w: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
        match m {
            WORK => {
                let all = std::mem::take(&mut *lock(&ORDERS));
                for o in all {
                    match o {
                        Order::Show(s) => {
                            let (id, note, who, tell) = *s;
                            begin(w, id, &note, &who, tell);
                        }
                        // Whoever closes it knows.
                        Order::Close(id) => drop(end(w, id)),
                    }
                }
                0
            }
            NEWS => {
                let (what, id) = (b as u32 & 0xFFFF, b as u32 >> 16);
                let is_click = matches!(what, NIN_BALLOONUSERCLICK | WM_LBUTTONUP | NIN_SELECT);
                if is_click || matches!(what, NIN_BALLOONTIMEOUT | NIN_BALLOONHIDE) {
                    // Numbers are cut to 16 bits there.
                    let full = SHOWN.with_borrow(|l| l.keys().find(|k| *k & 0xFFFF == id).copied());
                    if let Some(tell) = full.and_then(|id| end(w, id)) {
                        if is_click {
                            tell(What::Clicked);
                        }
                        tell(What::Closed);
                    }
                }
                0
            }
            // SAFETY: what the system has sent goes on to it.
            _ => unsafe { DefWindowProcW(w, m, a, b) },
        }
    }
}
