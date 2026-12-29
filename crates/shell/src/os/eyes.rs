//! Cameras and the screen. As in `film.rs`, the libraries are only loaded when
//! somebody wants to use a camera.

use crate::capture::Camera;
use fastshark_engine::capture::{Eye, Why};
use fastshark_engine::media::encode::Planes;
use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::core::{GUID, HRESULT, Interface, PWSTR, Result, s, w};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi;
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::BOOL;

type Function = unsafe extern "system" fn() -> isize;
type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type CreateAttributes = unsafe extern "system" fn(*mut Option<IMFAttributes>, u32) -> HRESULT;
type CreateType = unsafe extern "system" fn(*mut Option<IMFMediaType>) -> HRESULT;
type EnumDevices = unsafe extern "system" fn(*mut c_void, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT;
type CreateReader = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut Option<IMFSourceReader>) -> HRESULT;

#[derive(Clone, Copy)]
struct Api {
    create_attributes: CreateAttributes,
    create_type: CreateType,
    list: EnumDevices,
    create_reader: CreateReader,
}

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn api() -> Option<Api> {
    static ONE: OnceLock<Option<Api>> = OnceLock::new();
    // SAFETY: each thread may ask for this as often as it likes.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    *ONE.get_or_init(|| {
        let library = |name: windows::core::PCWSTR| {
            // SAFETY: a name that ends in zero, only looked for in the folder
            // of the system. The library stays until the process ends.
            let l = unsafe { LoadLibraryExW(name.0, null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
            (!l.is_null()).then_some(l)
        };
        let (platform, devices) = (library(w!("mfplat.dll"))?, library(w!("mf.dll"))?);
        let reader = library(w!("mfreadwrite.dll"))?;
        macro_rules! get {
            ($from:expr, $name:literal, $what:ty) => {
                // SAFETY: the type is the one that the documentation gives the
                // function with this name.
                unsafe { transmute::<Function, $what>(GetProcAddress($from, s!($name).0)?) }
            };
        }
        let start = get!(platform, "MFStartup", Startup);
        // SAFETY: the version of the headers; 1 leaves out the network.
        unsafe { start(MF_VERSION, 1) }.ok().ok()?;
        Some(Api {
            create_attributes: get!(platform, "MFCreateAttributes", CreateAttributes),
            create_type: get!(platform, "MFCreateMediaType", CreateType),
            list: get!(devices, "MFEnumDeviceSources", EnumDevices),
            create_reader: get!(reader, "MFCreateSourceReaderFromMediaSource", CreateReader),
        })
    })
}

fn nothing() -> windows::core::Error {
    windows::core::Error::empty()
}

impl Api {
    fn attributes(&self) -> Result<IMFAttributes> {
        let mut a = None;
        // SAFETY: a place for the result.
        unsafe { (self.create_attributes)(&mut a, 4) }.ok()?;
        a.ok_or_else(nothing)
    }

    fn all(&self) -> Result<Vec<IMFActivate>> {
        let a = self.attributes()?;
        let (mut list, mut count) = (null_mut(), 0);
        let mut out = Vec::new();
        // SAFETY: places for the results. The list has `count` entries, which
        // belong to us, and so does its memory.
        unsafe {
            a.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
            (self.list)(a.as_raw(), &mut list, &mut count).ok()?;
            for i in 0..count as usize {
                out.extend((*list.add(i)).take());
            }
            CoTaskMemFree(Some(list as *const c_void));
        }
        Ok(out)
    }
}

fn text(a: &IMFActivate, what: &GUID) -> Option<String> {
    let (mut s, mut n) = (PWSTR::null(), 0);
    // SAFETY: places for the results; the text belongs to us after that.
    unsafe {
        a.GetAllocatedString(what, &mut s, &mut n).ok()?;
        let out = s.to_string().ok();
        CoTaskMemFree(Some(s.0 as *const c_void));
        out
    }
}

pub fn cameras() -> Vec<(String, String)> {
    let all = api().and_then(|a| a.all().ok()).unwrap_or_default();
    let one = |a: &IMFActivate| {
        let id = text(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)?;
        Some((id, text(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| "Kamera".into())))
    };
    all.iter().filter_map(one).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Nv12,
    Yuy2,
    Rgb,
}

struct Lens {
    name: String,
    source: IMFMediaSource,
    reader: IMFSourceReader,
    form: Form,
    size: (usize, usize),
    /// Bytes from one row to the next; from below if it is negative.
    stride: isize,
    least: Duration,
    last: Option<Instant>,
}

impl Drop for Lens {
    fn drop(&mut self) {
        // SAFETY: nobody reads from it any more. The light goes out then.
        unsafe {
            let _ = self.source.Shutdown();
        }
    }
}

pub fn camera(device: Option<&str>, eye: &Eye) -> std::result::Result<Box<dyn Camera>, Why> {
    let api = api().ok_or(Why::Missing)?;
    let all = api.all().map_err(|_| Why::Missing)?;
    let id = |a: &IMFActivate| text(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK);
    let known = device.and_then(|d| all.iter().find(|a| id(a).as_deref() == Some(d)));
    let activate = known.or(all.first()).ok_or(Why::Missing)?;
    let lens = open(api, activate, eye).map_err(|_| Why::Busy)?;
    Ok(Box::new(lens))
}

fn both(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

fn open(api: Api, activate: &IMFActivate, eye: &Eye) -> Result<Lens> {
    let name = text(activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| "Kamera".into());
    // SAFETY: objects of the system that live as long as their owners; all
    // results have places of the right type.
    unsafe {
        let source: IMFMediaSource = activate.ActivateObject()?;
        let a = api.attributes()?;
        a.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let mut reader = None;
        (api.create_reader)(source.as_raw(), a.as_raw(), &mut reader).ok()?;
        let reader = reader.ok_or_else(nothing)?;
        // The size that is nearest to the wish, and fast enough.
        let mut best: Option<(u64, IMFMediaType)> = None;
        for i in 0..500 {
            let Ok(t) = reader.GetNativeMediaType(STREAM, i) else { break };
            let Ok((w, h)) = t.GetUINT64(&MF_MT_FRAME_SIZE).map(both) else { continue };
            let (n, d) = t.GetUINT64(&MF_MT_FRAME_RATE).map_or((30, 1), both);
            let rate = n / d.max(1);
            let off = u64::from(w.abs_diff(eye.width)) + u64::from(h.abs_diff(eye.height));
            let slow = u64::from((eye.rate.min(30) * 9 / 10).saturating_sub(rate)) * 100;
            if w * h > 0 && best.as_ref().is_none_or(|b| off + slow < b.0) {
                best = Some((off + slow, t));
            }
        }
        if let Some((_, t)) = best {
            reader.SetCurrentMediaType(STREAM, None, &t)?;
        }
        let forms =
            [(MFVideoFormat_NV12, Form::Nv12), (MFVideoFormat_YUY2, Form::Yuy2), (MFVideoFormat_RGB32, Form::Rgb)];
        let mut form = None;
        for (kind, f) in forms {
            let mut t = None;
            (api.create_type)(&mut t).ok()?;
            let t: IMFMediaType = t.ok_or_else(nothing)?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &kind)?;
            if reader.SetCurrentMediaType(STREAM, None, &t).is_ok() {
                form = Some(f);
                break;
            }
        }
        let form = form.ok_or_else(nothing)?;
        let t = reader.GetCurrentMediaType(STREAM)?;
        let (w, h) = both(t.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let usual = match form {
            Form::Nv12 => w,
            Form::Yuy2 => 2 * w,
            Form::Rgb => 4 * w,
        };
        let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(usual as i32, |s| s as i32) as isize;
        if w == 0 || h == 0 || w > 8192 || h > 8192 || stride.unsigned_abs() < usual as usize {
            return Err(nothing());
        }
        let least = Duration::from_secs(1) / eye.rate.max(1) * 9 / 10;
        Ok(Lens { name, source, reader, form, size: (w as usize, h as usize), stride, least, last: None })
    }
}

impl Lens {
    fn planes(&self, b: &[u8]) -> Option<Planes> {
        let ((w, h), stride) = (self.size, self.stride.unsigned_abs());
        let (cut_w, cut_h) = (w & !1, h & !1);
        let row = |y: usize| {
            let y = if self.stride < 0 { h - 1 - y } else { y };
            b.get(y * stride..(y + 1) * stride)
        };
        let mut data = Vec::with_capacity(Planes::size(cut_w, cut_h));
        match self.form {
            Form::Nv12 => {
                for y in 0..cut_h {
                    data.extend_from_slice(&row(y)?[..cut_w]);
                }
                for k in 0..2 {
                    for y in 0..cut_h / 2 {
                        let colors = b.get((h + y) * stride..)?.get(..cut_w)?;
                        data.extend(colors.iter().skip(k).step_by(2));
                    }
                }
            }
            Form::Yuy2 => {
                for y in 0..cut_h {
                    data.extend(row(y)?[..2 * cut_w].iter().step_by(2));
                }
                for k in [1, 3] {
                    for y in (0..cut_h).step_by(2) {
                        data.extend(row(y)?[..2 * cut_w].iter().skip(k).step_by(4));
                    }
                }
            }
            Form::Rgb => {
                let mut rgba = Vec::with_capacity(cut_w * cut_h * 4);
                for y in 0..cut_h {
                    rgba.extend(row(y)?[..4 * cut_w].as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]));
                }
                return Planes::from_rgba(&rgba, cut_w, cut_h);
            }
        }
        Some(Planes { width: cut_w, height: cut_h, data })
    }
}

impl Camera for Lens {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn next(&mut self) -> Option<Planes> {
        loop {
            let (mut flags, mut sample) = (0u32, None);
            // SAFETY: places for the results.
            unsafe { self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample)) }.ok()?;
            if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
                return None;
            }
            let Some(sample) = sample else { continue };
            // Some cameras are faster than anybody wants.
            if self.last.is_some_and(|l| l.elapsed() < self.least) {
                continue;
            }
            self.last = Some(Instant::now());
            // SAFETY: the buffer stays locked while its bytes are read.
            let planes = unsafe {
                let buffer: IMFMediaBuffer = sample.ConvertToContiguousBuffer().ok()?;
                let (mut at, mut n) = (null_mut(), 0);
                buffer.Lock(&mut at, None, Some(&mut n)).ok()?;
                let p = self.planes(std::slice::from_raw_parts(at, n as usize));
                let _ = buffer.Unlock();
                p
            };
            if planes.is_some() {
                return planes;
            }
        }
    }
}

// ---- The screen, and windows ----

/// Something to draw on, whose pixels can be read.
struct Sheet {
    dc: Gdi::HDC,
    map: Gdi::HBITMAP,
    before: Gdi::HGDIOBJ,
    bits: *const u32,
    size: (i32, i32),
}

impl Sheet {
    fn new(size: (i32, i32)) -> Option<Sheet> {
        if !(1..=16_384).contains(&size.0) || !(1..=16_384).contains(&size.1) {
            return None;
        }
        // SAFETY: simple calls; what they make belongs to the sheet.
        unsafe {
            let dc = Gdi::CreateCompatibleDC(null_mut());
            let mut about: Gdi::BITMAPINFO = std::mem::zeroed();
            about.bmiHeader = Gdi::BITMAPINFOHEADER {
                biSize: size_of::<Gdi::BITMAPINFOHEADER>() as u32,
                biWidth: size.0,
                // From above.
                biHeight: -size.1,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = null_mut();
            let map = Gdi::CreateDIBSection(dc, &about, Gdi::DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dc.is_null() || map.is_null() || bits.is_null() {
                Gdi::DeleteObject(map);
                Gdi::DeleteDC(dc);
                return None;
            }
            let before = Gdi::SelectObject(dc, map);
            Gdi::SetStretchBltMode(dc, Gdi::HALFTONE);
            Some(Sheet { dc, map, before, bits: bits.cast(), size })
        }
    }

    /// Draws something else on it, as large as it is.
    fn take(&self, from: Gdi::HDC, (w, h): (i32, i32)) {
        // SAFETY: both can be drawn on and have at least that size.
        unsafe {
            Gdi::StretchBlt(self.dc, 0, 0, self.size.0, self.size.1, from, 0, 0, w, h, Gdi::SRCCOPY);
        }
    }

    fn planes(&self) -> Option<Planes> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        // SAFETY: the bitmap has exactly these many pixels, and the system has
        // finished drawing after the flush.
        let pixels = unsafe {
            Gdi::GdiFlush();
            std::slice::from_raw_parts(self.bits, w * h)
        };
        Planes::from_pixels(pixels, w, h)
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        // SAFETY: all of them were made by `new`.
        unsafe {
            Gdi::SelectObject(self.dc, self.before);
            Gdi::DeleteObject(self.map);
            Gdi::DeleteDC(self.dc);
        }
    }
}

/// How large a picture of something is, in the room that is asked for.
fn fitting(whole: (i32, i32), eye: &Eye) -> (i32, i32) {
    let k = (f64::from(eye.width) / f64::from(whole.0)).min(f64::from(eye.height) / f64::from(whole.1)).min(1.0);
    let part = |v: i32| (((f64::from(v) * k) as i32) & !1).max(2);
    (part(whole.0), part(whole.1))
}

/// Says when the next picture is due.
struct Beat {
    pause: Duration,
    next: Instant,
}

impl Beat {
    fn new(eye: &Eye) -> Beat {
        Beat { pause: Duration::from_secs(1) / eye.rate.clamp(1, 30), next: Instant::now() }
    }

    fn wait(&mut self) {
        std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
        self.next = self.next.max(Instant::now()) + self.pause;
    }
}

struct Screen {
    from: Gdi::HDC,
    whole: (i32, i32),
    sheet: Sheet,
    beat: Beat,
}

pub fn screen(eye: &Eye) -> std::result::Result<Box<dyn Camera>, Why> {
    // SAFETY: simple questions.
    let whole = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if whole.0 <= 0 || whole.1 <= 0 {
        return Err(Why::Missing);
    }
    let sheet = Sheet::new(fitting(whole, eye)).ok_or(Why::Busy)?;
    // SAFETY: `Drop` gives it back.
    let from = unsafe { Gdi::GetDC(null_mut()) };
    if from.is_null() {
        return Err(Why::Busy);
    }
    Ok(Box::new(Screen { from, whole, sheet, beat: Beat::new(eye) }))
}

impl Camera for Screen {
    fn name(&self) -> String {
        "Képernyő".into()
    }

    fn next(&mut self) -> Option<Planes> {
        self.beat.wait();
        // While the computer is locked nothing can be seen, but it goes on.
        self.sheet.take(self.from, self.whole);
        self.sheet.planes()
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: it comes from `GetDC`.
        unsafe {
            Gdi::ReleaseDC(null_mut(), self.from);
        }
    }
}

fn title(w: HWND) -> String {
    let mut b = [0; 512];
    // SAFETY: as much room as is said.
    let n = unsafe { GetWindowTextW(w, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

pub fn windows() -> Vec<(String, String)> {
    /// Those that the user would call a window.
    unsafe extern "system" fn one(w: HWND, all: LPARAM) -> BOOL {
        // SAFETY: simple questions about a window; the list is that of the
        // caller, who waits.
        unsafe {
            let mut hidden = 0u32;
            let size = size_of::<u32>() as u32;
            DwmGetWindowAttribute(w, DWMWA_CLOAKED as u32, (&raw mut hidden).cast(), size);
            let is_tool = GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0;
            if IsWindowVisible(w) != 0 && IsIconic(w) == 0 && hidden == 0 && !is_tool {
                let t = title(w);
                if !t.is_empty() {
                    (*(all as *mut Vec<(String, String)>)).push(((w as usize).to_string(), t));
                }
            }
        }
        1
    }
    let mut all = Vec::new();
    // SAFETY: the function only runs until this call is over.
    unsafe {
        EnumWindows(Some(one), &raw mut all as LPARAM);
    }
    all
}

struct Window {
    window: HWND,
    eye: Eye,
    name: String,
    /// As large as the window, and as large as is asked for.
    sheets: Option<(Sheet, Sheet)>,
    beat: Beat,
}

// SAFETY: the number of a window may be used by every thread, and the sheets
// belong to the one that has the window.
unsafe impl Send for Window {}

pub fn window(eye: &Eye) -> std::result::Result<Box<dyn Camera>, Why> {
    let window = eye.device.parse::<usize>().map_err(|_| Why::Missing)? as HWND;
    // SAFETY: a question that any number may be asked about.
    if unsafe { IsWindow(window) } == 0 {
        return Err(Why::Missing);
    }
    Ok(Box::new(Window { window, eye: eye.clone(), name: title(window), sheets: None, beat: Beat::new(eye) }))
}

impl Camera for Window {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn next(&mut self) -> Option<Planes> {
        /// Also what the graphics card has drawn.
        const ALL: u32 = 2;
        self.beat.wait();
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: questions about a window that may be gone; then they say no.
        let is_there = unsafe { IsWindow(self.window) != 0 && GetWindowRect(self.window, &mut r) != 0 };
        if !is_there {
            return None;
        }
        // SAFETY: as before.
        let is_small = unsafe { IsIconic(self.window) != 0 };
        let whole = (r.right - r.left, r.bottom - r.top);
        if !is_small && self.sheets.as_ref().is_none_or(|s| s.0.size != whole) {
            self.sheets = Some((Sheet::new(whole)?, Sheet::new(fitting(whole, &self.eye))?));
        }
        let (large, small) = self.sheets.as_ref()?;
        // Of one that is put away the last picture stays.
        if !is_small {
            // SAFETY: the sheet is as large as the window.
            unsafe {
                PrintWindow(self.window, large.dc, ALL);
            }
            small.take(large.dc, large.size);
        }
        small.planes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_there_is() {
        // Most computers that run this have no camera, but asking must work.
        for (id, name) in cameras() {
            assert!(!id.is_empty() && !name.is_empty());
        }
        let eye = Eye { device: String::new(), screen: true, width: 640, height: 480, rate: 30 };
        let Ok(mut s) = screen(&eye) else { panic!("no screen") };
        for _ in 0..3 {
            let p = s.next().expect("a picture");
            assert!(p.width <= 640 && p.height <= 480 && p.data.len() == Planes::size(p.width, p.height));
        }
        for (device, name) in windows().into_iter().take(3) {
            assert!(!name.is_empty());
            // It may be closed meanwhile.
            if let Ok(mut w) = window(&Eye { device, ..eye.clone() }) {
                w.next();
            }
        }
        assert!(window(&Eye { device: "x".into(), ..eye }).is_err());
    }
}
