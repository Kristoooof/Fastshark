//! The decoders and encoders of Windows, which let the graphics card do the
//! work.
//!
//! The libraries are only loaded when they are needed, and by the process for
//! films alone: some editions of Windows do not have them.

use super::dx::Direct;
use crate::film::{Backend, Coding, Give, Show};
use fastshark_engine::media::Codec;
use std::ffi::c_void;
use std::mem::{ManuallyDrop, transmute};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIFactory1};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, HRESULT, Interface, Result, s, w};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

type Out<T> = *mut Option<T>;
type Function = unsafe extern "system" fn() -> isize;
type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type Create<T> = unsafe extern "system" fn(Out<T>) -> HRESULT;
type CreateBuffer = unsafe extern "system" fn(u32, Out<IMFMediaBuffer>) -> HRESULT;
type CreateManager = unsafe extern "system" fn(*mut u32, Out<IMFDXGIDeviceManager>) -> HRESULT;
type CreateDevice = unsafe extern "system" fn(
    *mut c_void,
    D3D_DRIVER_TYPE,
    HMODULE,
    D3D11_CREATE_DEVICE_FLAG,
    *const c_void,
    u32,
    u32,
    Out<ID3D11Device>,
    *mut c_void,
    Out<ID3D11DeviceContext>,
) -> HRESULT;
type CreateFactory = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
type EnumTransforms = unsafe extern "system" fn(
    GUID,
    i32,
    *const MFT_REGISTER_TYPE_INFO,
    *const MFT_REGISTER_TYPE_INFO,
    *mut *mut Option<IMFActivate>,
    *mut u32,
) -> HRESULT;

type EnumFor = unsafe extern "system" fn(
    GUID,
    i32,
    *const MFT_REGISTER_TYPE_INFO,
    *const MFT_REGISTER_TYPE_INFO,
    *mut c_void,
    *mut *mut Option<IMFActivate>,
    *mut u32,
) -> HRESULT;
type CreateAttributes = unsafe extern "system" fn(Out<IMFAttributes>, u32) -> HRESULT;

/// What is used of the libraries.
#[derive(Clone, Copy)]
struct Api {
    startup: Startup,
    create_type: Create<IMFMediaType>,
    create_sample: Create<IMFSample>,
    create_buffer: CreateBuffer,
    create_manager: CreateManager,
    create_attributes: CreateAttributes,
    find: EnumTransforms,
    /// Not in old versions of Windows 10.
    find_for: Option<EnumFor>,
    create_device: CreateDevice,
    create_factory: CreateFactory,
}

impl Api {
    fn load() -> Option<Api> {
        let library = |name: windows::core::PCWSTR| {
            // SAFETY: a name that ends in zero, only looked for in the folder
            // of the system. The library stays until the process ends.
            let l = unsafe { LoadLibraryExW(name.0, null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
            (!l.is_null()).then_some(l)
        };
        let (platform, graphics) = (library(w!("mfplat.dll"))?, library(w!("d3d11.dll"))?);
        let screens = library(w!("dxgi.dll"))?;
        macro_rules! get {
            ($from:expr, $name:literal, $what:ty) => {
                // SAFETY: the field has the type that the documentation gives
                // the function with this name.
                unsafe { transmute::<Function, $what>(GetProcAddress($from, s!($name).0)?) }
            };
        }
        Some(Api {
            startup: get!(platform, "MFStartup", Startup),
            create_type: get!(platform, "MFCreateMediaType", Create<IMFMediaType>),
            create_sample: get!(platform, "MFCreateSample", Create<IMFSample>),
            create_buffer: get!(platform, "MFCreateMemoryBuffer", CreateBuffer),
            create_manager: get!(platform, "MFCreateDXGIDeviceManager", CreateManager),
            create_attributes: get!(platform, "MFCreateAttributes", CreateAttributes),
            find: get!(platform, "MFTEnumEx", EnumTransforms),
            // SAFETY: as above.
            find_for: unsafe { GetProcAddress(platform, s!("MFTEnum2").0).map(|f| transmute::<Function, EnumFor>(f)) },
            create_device: get!(graphics, "D3D11CreateDevice", CreateDevice),
            create_factory: get!(screens, "CreateDXGIFactory1", CreateFactory),
        })
    }

    fn media_type(&self) -> Result<IMFMediaType> {
        let mut t = None;
        // SAFETY: a place for the result.
        unsafe { (self.create_type)(&mut t) }.ok()?;
        t.ok_or_else(nothing)
    }

    /// A sample with a copy of these bytes.
    fn sample(&self, pts: i64, data: &[u8]) -> Result<IMFSample> {
        let (mut sample, mut buffer) = (None, None);
        // SAFETY: places for the results; the buffer has the size of the data.
        unsafe {
            (self.create_sample)(&mut sample).ok()?;
            (self.create_buffer)(data.len() as u32, &mut buffer).ok()?;
            let (sample, buffer) = (sample.ok_or_else(nothing)?, buffer.ok_or_else(nothing)?);
            let mut at = null_mut();
            buffer.Lock(&mut at, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), at, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            sample.AddBuffer(&buffer)?;
            // In tenths of a microsecond.
            sample.SetSampleTime(pts.saturating_mul(10))?;
            Ok(sample)
        }
    }

    /// An empty place for so many bytes. If it looked full, the decoder would
    /// not take it.
    fn room(&self, bytes: u32) -> Result<IMFSample> {
        let (mut sample, mut buffer) = (None, None);
        // SAFETY: places for the results.
        unsafe {
            (self.create_sample)(&mut sample).ok()?;
            (self.create_buffer)(bytes.min(64 << 20), &mut buffer).ok()?;
            let (sample, buffer) = (sample.ok_or_else(nothing)?, buffer.ok_or_else(nothing)?);
            sample.AddBuffer(&buffer)?;
            Ok(sample)
        }
    }

    /// All transforms of a kind, the best ones first. Those of a card only come
    /// to life when they were asked for with it.
    fn transforms(
        &self,
        kind: GUID,
        flags: i32,
        input: GUID,
        output: Option<GUID>,
        card: Option<&Card>,
    ) -> Vec<IMFActivate> {
        let video = |sub| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: sub };
        let (input, output) = (video(input), output.map(video));
        let (mut list, mut count) = (null_mut(), 0);
        let to = output.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        let r = if let Some(card) = card {
            let Some(find) = self.find_for else { return Vec::new() };
            let mut id = [0; 8];
            id[..4].copy_from_slice(&card.id.0.to_le_bytes());
            id[4..].copy_from_slice(&card.id.1.to_le_bytes());
            let mut about = None;
            // SAFETY: a place for the result, then valid descriptions and
            // places for the results.
            unsafe {
                if (self.create_attributes)(&mut about, 1).is_err() {
                    return Vec::new();
                }
                let Some(about) = about.filter(|a| a.SetBlob(&MFT_ENUM_ADAPTER_LUID, &id).is_ok()) else {
                    return Vec::new();
                };
                find(kind, flags, &input, to, about.as_raw(), &mut list, &mut count)
            }
        } else {
            // SAFETY: valid descriptions, and places for the results.
            unsafe { (self.find)(kind, flags, &input, to, &mut list, &mut count) }
        };
        if r.is_err() || list.is_null() {
            return Vec::new();
        }
        // SAFETY: an array of this length, whose entries are taken over. The
        // memory of the array itself belongs to whoever called.
        unsafe {
            let all = (0..count as usize).filter_map(|i| list.add(i).read()).collect();
            CoTaskMemFree(Some(list.cast()));
            all
        }
    }
}

/// Says at which step something went wrong.
pub fn at<T>(step: &str, r: Result<T>) -> std::result::Result<T, String> {
    r.map_err(|e| format!("{step}: {}", code(&e)))
}

pub fn code(e: &windows::core::Error) -> String {
    format!("0x{:08X}", e.code().0)
}

pub fn nothing() -> windows::core::Error {
    windows::core::Error::from(windows::Win32::Foundation::E_POINTER)
}

/// Everything in the machine that may know films: cards, and what many
/// processors have built in. The latter come first: their pictures are in the
/// memory of the processor already, and a large card can go on sleeping.
fn adapters(api: &Api) -> Result<Vec<IDXGIAdapter1>> {
    // SAFETY: places for the results; asks until there are no more.
    unsafe {
        let mut at = null_mut();
        (api.create_factory)(&IDXGIFactory1::IID, &mut at).ok()?;
        let factory = IDXGIFactory1::from_raw(at);
        let mut all = Vec::new();
        for i in 0..16 {
            let Ok(a) = factory.EnumAdapters1(i) else { break };
            let about = a.GetDesc1()?;
            // Screens of another kind can make the same one appear twice.
            let kind = (about.VendorId, about.DeviceId, about.SubSysId, about.Revision);
            let is_new = all.iter().all(|(_, k, _)| *k != kind);
            if about.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 && is_new {
                all.push((about.DedicatedVideoMemory, kind, a));
            }
        }
        all.sort_by_key(|a| a.0);
        Ok(all.into_iter().map(|a| a.2).collect())
    }
}

/// One of them, as far as films need it.
pub struct Card {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    pub name: String,
    /// Tells it from others with the same name.
    pub id: (u32, i32),
}

impl Card {
    fn open(api: &Api, adapter: &IDXGIAdapter1) -> Result<Card> {
        let (mut device, mut context) = (None, None);
        // SAFETY: an adapter of the system, and places for the results.
        unsafe {
            (api.create_device)(
                adapter.as_raw(),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut device,
                null_mut(),
                &mut context,
            )
            .ok()?;
            let (device, context) = (device.ok_or_else(nothing)?, context.ok_or_else(nothing)?);
            // The decoder has threads of its own.
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut manager, mut token) = (None, 0);
            (api.create_manager)(&mut token, &mut manager).ok()?;
            let manager: IMFDXGIDeviceManager = manager.ok_or_else(nothing)?;
            manager.ResetDevice(&device, token)?;
            let about = adapter.GetDesc1()?;
            let id = (about.AdapterLuid.LowPart, about.AdapterLuid.HighPart);
            let about = about.Description;
            let end = about.iter().position(|c| *c == 0).unwrap_or(about.len());
            Ok(Card { device, context, manager, name: String::from_utf16_lossy(&about[..end]), id })
        }
    }

    /// Whether the card itself knows the codec, not only a program for it.
    fn decodes(&self, kind: Codec, (w, h): (u32, u32)) -> bool {
        let profile = match kind {
            Codec::H264 => D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
            Codec::Vp9 => D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0,
            Codec::Av1 => D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
            Codec::H265 => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
            Codec::Vp8 => D3D11_DECODER_PROFILE_VP8_VLD,
            _ => return false,
        };
        let Ok(d) = self.device.cast::<ID3D11VideoDevice>() else { return false };
        let about =
            D3D11_VIDEO_DECODER_DESC { Guid: profile, SampleWidth: w, SampleHeight: h, OutputFormat: DXGI_FORMAT_NV12 };
        // SAFETY: a valid profile, format and size. Older ones only know films
        // up to some size.
        unsafe {
            d.CheckVideoDecoderFormat(&profile, DXGI_FORMAT_NV12).is_ok_and(|yes| yes.as_bool())
                && d.GetVideoDecoderConfigCount(&about).is_ok_and(|n| n > 0)
        }
    }
}

fn ready() -> std::result::Result<Api, String> {
    // SAFETY: once for each thread; ends with the process.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let api = Api::load().ok_or("a Windows médiakönyvtára hiányzik")?;
    // SAFETY: the version these descriptions are for. Without network.
    let started = unsafe { (api.startup)(MF_VERSION, MFSTARTUP_LITE) }.ok();
    started.map_err(|e| format!("a Windows médiakönyvtára nem indul: {}", code(&e)))?;
    Ok(api)
}

fn format_of(kind: Codec) -> Option<GUID> {
    match kind {
        Codec::H264 => Some(MFVideoFormat_H264),
        Codec::Vp9 => Some(MFVideoFormat_VP90),
        Codec::Av1 => Some(MFVideoFormat_AV1),
        Codec::H265 => Some(MFVideoFormat_HEVC),
        Codec::Vp8 => Some(MFVideoFormat_VP80),
        _ => None,
    }
}

/// Those that can be opened, and why the others cannot.
fn cards(api: &Api) -> (Vec<Rc<Card>>, Vec<String>) {
    let (mut all, mut why) = (Vec::new(), Vec::new());
    for a in adapters(api).unwrap_or_default() {
        match Card::open(api, &a) {
            Ok(c) => all.push(Rc::new(c)),
            Err(e) => why.push(format!("a videókártya nem érhető el: {}", code(&e))),
        }
    }
    if all.is_empty() && why.is_empty() {
        why.push("a gépben nincs hozzá való egység".into());
    }
    (all, why)
}

/// An error if the machine cannot do it, or with `soft` not even Windows.
pub fn open(kind: Codec, size: (u32, u32), soft: bool) -> std::result::Result<Box<dyn Backend>, String> {
    let api = ready()?;
    let (cards, mut why) = cards(&api);
    if crate::dx::front(kind).is_some() {
        for card in &cards {
            match Direct::new(card.clone(), kind, size) {
                Ok(d) => return Ok(Box::new(d)),
                Err(e) => why.push(format!("{}: {e}", card.name)),
            }
        }
    }
    let sub = format_of(kind).ok_or("ismeretlen")?;
    let flags = MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0;
    let all = api.transforms(MFT_CATEGORY_VIDEO_DECODER, flags, sub, None, None);
    if all.is_empty() {
        why.push("a Windowsban nincs hozzá dekóder".into());
    }
    let able = cards.into_iter().filter(|c| c.decodes(kind, size)).map(Some);
    for (a, card) in able.chain(soft.then_some(None)).flat_map(|c| all.iter().map(move |a| (a, c.clone()))) {
        let name = card.as_ref().map_or("Windows".into(), |c| c.name.clone());
        match Decoder::new(api, a, card, sub, size, soft) {
            Ok(d) => return Ok(Box::new(d)),
            Err(e) => why.push(format!("{name}: a Windows dekódere nem indul, {e}")),
        }
        // SAFETY: nobody uses it any more; the next try gets a new one.
        let _ = unsafe { a.ShutdownObject() };
    }
    why.dedup();
    Err(why.join("; "))
}

struct Decoder {
    api: Api,
    transform: IMFTransform,
    card: Option<Rc<Card>>,
    /// A place that the processor can read, and what fits into it.
    copy: Option<(ID3D11Texture2D, u32, u32, DXGI_FORMAT)>,
    /// What comes out: left, top, width and height of what is seen, and the
    /// size of the whole.
    seen: [u32; 4],
    whole: (u32, u32),
    /// As the film itself says. Decoders like to count in blocks of sixteen.
    wanted: (u32, u32),
    is_wide: bool,
    /// Without it the decoder wants a place for each picture.
    gives_samples: bool,
    room: u32,
    soft: bool,
    name: String,
}

fn both(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}

impl Decoder {
    fn new(
        api: Api,
        a: &IMFActivate,
        card: Option<Rc<Card>>,
        sub: GUID,
        (w, h): (u32, u32),
        soft: bool,
    ) -> std::result::Result<Decoder, String> {
        // SAFETY: calls to objects of the system in the documented order, with
        // results that are checked.
        unsafe {
            let transform: IMFTransform = at("létrehozás", a.ActivateObject())?;
            if let Ok(a) = transform.GetAttributes() {
                // No waiting for pictures that could come before.
                let _ = a.SetUINT32(&CODECAPI_AVLowLatencyMode, 1);
            }
            let is_aware = transform.GetAttributes().and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE)).unwrap_or(0) != 0;
            let card = card.filter(|_| is_aware);
            if let Some(c) = &card {
                at("kártya", transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, c.manager.as_raw() as usize))?;
            } else if !soft {
                return Err("nem ismeri a videókártyát".into());
            }
            let describe = || {
                let t = api.media_type()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, &sub)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, both(w, h))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, both(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32)?;
                Ok(t)
            };
            at("bemenet", describe().and_then(|t| transform.SetInputType(0, &t, 0)))?;
            let name = card.as_ref().map_or("Windows".into(), |c| c.name.clone());
            let mut d = Decoder {
                api,
                transform,
                card,
                copy: None,
                seen: [0; 4],
                whole: (w, h),
                wanted: (w, h),
                is_wide: false,
                gives_samples: false,
                room: 0,
                soft,
                name,
            };
            at("kimenet", d.choose_output())?;
            at("indítás", d.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0))?;
            at("kezdés", d.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0))?;
            Ok(d)
        }
    }

    /// Takes the one form of picture that is understood here.
    fn choose_output(&mut self) -> Result<()> {
        for i in 0..32 {
            // SAFETY: asks for types until there are no more, and gives one of
            // them back.
            unsafe {
                let t = self.transform.GetOutputAvailableType(0, i)?;
                let sub = t.GetGUID(&MF_MT_SUBTYPE)?;
                if sub != MFVideoFormat_NV12 && sub != MFVideoFormat_P010 {
                    continue;
                }
                self.transform.SetOutputType(0, &t, 0)?;
                self.is_wide = sub == MFVideoFormat_P010;
                let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
                self.whole = ((size >> 32) as u32, size as u32);
                let mut area = [0u8; size_of::<MFVideoArea>()];
                self.seen = match t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None) {
                    Ok(()) => {
                        // Two offsets, of which the second half counts, and
                        // the size.
                        let n = |i: usize| i32::from_le_bytes([area[i], area[i + 1], area[i + 2], area[i + 3]]);
                        [n(0) >> 16, n(4) >> 16, n(8), n(12)].map(|v| v.max(0) as u32)
                    }
                    Err(_) => [0, 0, self.whole.0, self.whole.1],
                };
                for (own, wanted) in self.seen[2..].iter_mut().zip([self.wanted.0, self.wanted.1]) {
                    if *own > wanted && *own - wanted < 32 {
                        *own = wanted;
                    }
                }
                let info = self.transform.GetOutputStreamInfo(0)?;
                let gives = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
                self.gives_samples = info.dwFlags & gives as u32 != 0;
                self.room = info.cbSize;
            }
            return Ok(());
        }
        Err(nothing())
    }

    /// Everything that is ready.
    fn pull(&mut self, show: &mut Show) -> std::result::Result<(), String> {
        let mut changes = 0;
        loop {
            let own = if self.gives_samples { None } else { Some(at("hely", self.api.room(self.room))?) };
            let mut out = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(own), ..Default::default() }];
            let mut status = 0;
            // SAFETY: one stream with one place for a sample.
            let r = unsafe { self.transform.ProcessOutput(0, &mut out, &mut status) };
            let [o] = out;
            let (sample, events) = (ManuallyDrop::into_inner(o.pSample), ManuallyDrop::into_inner(o.pEvents));
            drop(events);
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        self.hand_over(&s, show)?;
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE && changes < 8 => {
                    changes += 1;
                    at("új kimenet", self.choose_output())?;
                }
                Err(e) => return at("kép kérése", Err(e)),
            }
        }
    }

    fn hand_over(&mut self, s: &IMFSample, show: &mut Show) -> std::result::Result<(), String> {
        // SAFETY: a sample of the decoder.
        let (pts, buffer) = unsafe { (s.GetSampleTime().unwrap_or(0) / 10, s.GetBufferByIndex(0)) };
        let buffer = at("kép", buffer)?;
        let shown = match (buffer.cast::<IMFDXGIBuffer>(), self.card.clone()) {
            (Ok(b), Some(card)) => self.show_card(&card, &b, pts, show),
            _ if self.soft => self.show_memory(s, pts, show),
            // Then our own decoder is as good.
            _ => return Err("a kép nem a videóegységtől jött".into()),
        };
        if at("kép olvasása", shown)? {
            Ok(())
        } else {
            Err(format!("a kép mérete: {:?}, {:?}", self.whole, self.seen))
        }
    }

    fn give(&self, all: &[u8], stride: usize, rows: usize, pts: i64, show: &mut Show) -> bool {
        crate::dx::give(all, stride, rows, self.seen, self.is_wide, pts, show)
    }

    fn show_card(&mut self, card: &Card, b: &IMFDXGIBuffer, pts: i64, show: &mut Show) -> Result<bool> {
        // SAFETY: calls to objects of the system whose results are checked; the
        // mapped memory has as many rows as the format says and is only read
        // before it is given back.
        unsafe {
            let mut at = null_mut();
            b.GetResource(&ID3D11Texture2D::IID, &mut at)?;
            let from = ID3D11Texture2D::from_raw(at);
            let index = b.GetSubresourceIndex()?;
            let mut about = D3D11_TEXTURE2D_DESC::default();
            from.GetDesc(&mut about);
            if ![DXGI_FORMAT_NV12, DXGI_FORMAT_P010].contains(&about.Format) {
                return Err(nothing());
            }
            self.is_wide = about.Format == DXGI_FORMAT_P010;
            let wanted = (about.Width, about.Height, about.Format);
            if self.copy.as_ref().is_none_or(|c| (c.1, c.2, c.3) != wanted) {
                let place = D3D11_TEXTURE2D_DESC {
                    Width: about.Width,
                    Height: about.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: about.Format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut new = None;
                card.device.CreateTexture2D(&place, None, Some(&mut new))?;
                self.copy = Some((new.ok_or_else(nothing)?, wanted.0, wanted.1, wanted.2));
            }
            let Some((to, ..)) = &self.copy else { return Ok(false) };
            card.context.CopySubresourceRegion(to, 0, 0, 0, 0, &from, index, None);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            card.context.Map(to, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let (stride, rows) = (m.RowPitch as usize, about.Height as usize);
            let all = std::slice::from_raw_parts(m.pData.cast::<u8>().cast_const(), stride * (rows + rows / 2));
            let ok = self.give(all, stride, rows, pts, show);
            card.context.Unmap(to, 0);
            Ok(ok)
        }
    }

    fn show_memory(&self, s: &IMFSample, pts: i64, show: &mut Show) -> Result<bool> {
        // SAFETY: the memory has the length that the call says, and is only
        // read while it is locked.
        unsafe {
            let b = s.ConvertToContiguousBuffer()?;
            let (mut at, mut n) = (null_mut(), 0);
            b.Lock(&mut at, None, Some(&mut n))?;
            let all = std::slice::from_raw_parts(at.cast_const(), n as usize);
            let stride = self.whole.0 as usize * if self.is_wide { 2 } else { 1 };
            let ok = self.give(all, stride, self.whole.1 as usize, pts, show);
            b.Unlock()?;
            Ok(ok)
        }
    }
}

impl Backend for Decoder {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn push(&mut self, pts: i64, data: &[u8], show: &mut Show) -> std::result::Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let s = at("minta", self.api.sample(pts, data))?;
        // SAFETY: a whole sample for the only stream.
        let give = |t: &IMFTransform| unsafe { t.ProcessInput(0, &s, 0) };
        if let Err(e) = give(&self.transform) {
            if e.code() != MF_E_NOTACCEPTING {
                return at("minta átadása", Err(e));
            }
            self.pull(show)?;
            at("minta átadása", give(&self.transform))?;
        }
        self.pull(show)
    }

    fn drain(&mut self, show: &mut Show) -> std::result::Result<(), String> {
        // SAFETY: messages without data.
        at("vége", unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) })?;
        self.pull(show)?;
        // SAFETY: as above.
        at("újrakezdés", unsafe { self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0) })
    }

    fn reset(&mut self) -> std::result::Result<(), String> {
        // SAFETY: a message without data.
        at("ürítés", unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) })
    }
}

// ---- The other way round ----

/// See [`open`]. `how`: bits and pictures per second.
pub fn encoder(
    kind: Codec,
    size: (u32, u32),
    how: (u32, u32),
    soft: bool,
) -> std::result::Result<Box<dyn Coding>, String> {
    let (api, sub) = (ready()?, format_of(kind).ok_or("ismeretlen")?);
    let mut why = Vec::new();
    for (a, card) in encoders(&api, sub, &cards(&api).0, soft) {
        let name = title(&a);
        let first = trust(api, &a, card.clone(), kind, &name);
        match first.and_then(|()| Encoder::new(api, &a, card, sub, size, how)) {
            Ok(e) => return Ok(Box::new(e)),
            Err(e) => why.push(format!("{name}: {e}")),
        }
        // SAFETY: nobody uses it any more; the next try gets a new one.
        let _ = unsafe { a.ShutdownObject() };
    }
    why.dedup();
    Err(if why.is_empty() { "nincs hozzá kódoló".into() } else { why.join("; ") })
}

/// Lets an encoder make a few pictures, once in each process, before anybody
/// relies on it.
fn trust(
    api: Api,
    a: &IMFActivate,
    card: Option<Rc<Card>>,
    kind: Codec,
    name: &str,
) -> std::result::Result<(), String> {
    static TRIED: Mutex<Vec<(String, std::result::Result<(), String>)>> = Mutex::new(Vec::new());
    let mut tried = TRIED.lock().unwrap_or_else(PoisonError::into_inner);
    let name = format!("{name}, {}", card.as_ref().map_or("", |c| &c.name));
    if let Some(known) = tried.iter().find(|t| t.0 == name) {
        return known.1.clone();
    }
    let new = make_some(api, a, card, kind, (640, 368), 8).map(drop);
    // SAFETY: nobody uses it any more; the next one is a new one.
    let _ = unsafe { a.ShutdownObject() };
    tried.push((name, new.clone()));
    new
}

/// Makes a film of so many pictures and looks at it. Milliseconds for each.
fn make_some(
    api: Api,
    a: &IMFActivate,
    card: Option<Rc<Card>>,
    kind: Codec,
    size: (u32, u32),
    count: usize,
) -> std::result::Result<f64, String> {
    let sub = format_of(kind).ok_or("ismeretlen")?;
    let mut e = Encoder::new(api, a, card, sub, size, (8_000_000, 30))?;
    let film: Vec<_> = (0..count).map(|i| crate::film::picture(size, i).data).collect();
    let (start, mut packets) = (std::time::Instant::now(), Vec::new());
    let mut give = |pts, _, data: Vec<u8>| packets.push((pts, data));
    for (i, p) in film.iter().enumerate() {
        e.push(i as i64 * 1000, i == 0, p, &mut give).map_err(|e| format!("{i}. kép: {e}"))?;
    }
    e.drain(&mut give)?;
    let each = start.elapsed().as_secs_f64() * 1000.0 / count as f64;
    crate::film::is_well_made(kind, &packets, size, count)?;
    Ok(each)
}

/// All that could do it, each with the card it belongs to.
fn encoders(api: &Api, sub: GUID, cards: &[Rc<Card>], soft: bool) -> Vec<(IMFActivate, Option<Rc<Card>>)> {
    let find = |flags: MFT_ENUM_FLAG, card: Option<&Card>| {
        let flags = flags.0 | MFT_ENUM_FLAG_SORTANDFILTER.0;
        api.transforms(MFT_CATEGORY_VIDEO_ENCODER, flags, MFVideoFormat_NV12, Some(sub), card)
    };
    let mut all = Vec::new();
    for card in cards {
        all.extend(find(MFT_ENUM_FLAG_HARDWARE, Some(card)).into_iter().map(|a| (a, Some(card.clone()))));
    }
    // Where Windows does not know what belongs together, that has to be tried.
    if all.is_empty() {
        for a in find(MFT_ENUM_FLAG_HARDWARE, None) {
            all.extend(cards.iter().cloned().map(Some).chain([None]).map(|c| (a.clone(), c)));
        }
    }
    if soft {
        all.extend(find(MFT_ENUM_FLAG_SYNCMFT, None).into_iter().map(|a| (a, None)));
    }
    all
}

/// What its maker calls it.
fn title(a: &IMFActivate) -> String {
    let mut to = [0; 128];
    let mut n = 0;
    // SAFETY: a place for the text and for its length.
    let r = unsafe { a.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut to, Some(&mut n)) };
    if r.is_ok() { String::from_utf16_lossy(&to[..(n as usize).min(to.len())]) } else { "kódoló".into() }
}

/// Everything about this machine that could matter, one line for each thing.
/// `all`: not only the encoders.
pub fn report(all: bool) -> Vec<String> {
    let api = match ready() {
        Ok(a) => a,
        Err(e) => return vec![e],
    };
    let (cards, mut out) = cards(&api);
    for card in cards.iter().filter(|_| all) {
        for (kind, name) in [(Codec::H265, "H.265"), (Codec::Av1, "AV1"), (Codec::Vp9, "VP9")] {
            let said = [false, true].map(|is_deep| match super::dx::try_out(card, kind, is_deep) {
                Ok(()) => "jó".into(),
                Err(e) => e,
            });
            out.push(format!("{}, {name}: 8 bit: {}, 10 bit: {}", card.name, said[0], said[1]));
        }
        for size in [(1920, 1080), (3840, 2160)] {
            out.push(format!("{}, VP9, {}x{}: {}", card.name, size.0, size.1, super::dx::measure(card, size)));
        }
    }
    for (kind, name) in [(Codec::H264, "H.264"), (Codec::Av1, "AV1")] {
        let Some(sub) = format_of(kind) else { continue };
        let found = encoders(&api, sub, &cards, true);
        if found.is_empty() {
            out.push(format!("{name} kódoló: nincs"));
        }
        for (a, card) in found {
            let with = card.as_ref().map_or("kártya nélkül".into(), |c| c.name.clone());
            let said = match make_some(api, &a, card, kind, (1920, 1080), 60) {
                Ok(each) => format!("jó, 1080p: {each:.1} ms képenként"),
                Err(e) => e,
            };
            out.push(format!("{name} kódoló, {}, {with}: {said}", title(&a)));
            // SAFETY: nobody uses it any more.
            let _ = unsafe { a.ShutdownObject() };
        }
    }
    out
}

struct Encoder {
    api: Api,
    transform: IMFTransform,
    /// Those of graphics cards say when they want something and when they have
    /// something. That of Windows is asked.
    events: Option<IMFMediaEventGenerator>,
    settings: Option<ICodecAPI>,
    /// Pictures that it wants.
    wanted: u32,
    size: (usize, usize),
    /// How long a picture is shown, in tenths of a microsecond.
    length: i64,
    gives_samples: bool,
    room: u32,
    /// Both colours by turns.
    pairs: Vec<u8>,
    name: String,
    _card: Option<Rc<Card>>,
}

impl Encoder {
    fn new(
        api: Api,
        a: &IMFActivate,
        card: Option<Rc<Card>>,
        sub: GUID,
        (w, h): (u32, u32),
        (bits, pictures): (u32, u32),
    ) -> std::result::Result<Encoder, String> {
        // SAFETY: calls to objects of the system in the documented order, with
        // results that are checked.
        unsafe {
            let transform: IMFTransform = at("létrehozás", a.ActivateObject())?;
            let about = transform.GetAttributes().ok();
            let is = |k: &GUID| about.as_ref().and_then(|a| a.GetUINT32(k).ok()).unwrap_or(0) != 0;
            let events = is(&MF_TRANSFORM_ASYNC).then(|| transform.cast::<IMFMediaEventGenerator>()).transpose();
            let events = at("események", events)?;
            if let (Some(_), Some(a)) = (&events, &about) {
                at("feloldás", a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1))?;
            }
            let card = card.filter(|_| is(&MF_SA_D3D11_AWARE));
            if let Some(c) = &card {
                at("kártya", transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, c.manager.as_raw() as usize))?;
            }
            // What is not known is left as it is.
            let settings = transform.cast::<ICodecAPI>().ok();
            let set = |k: &GUID, v: VARIANT| settings.as_ref().is_some_and(|s| s.SetValue(k, &v).is_ok());
            set(&CODECAPI_AVEncCommonRateControlMode, (eAVEncCommonRateControlMode_CBR.0 as u32).into());
            set(&CODECAPI_AVEncCommonMeanBitRate, bits.into());
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0u32.into());
            set(&CODECAPI_AVEncMPVGOPSize, (pictures * 4).into());
            set(&CODECAPI_AVLowLatencyMode, true.into());
            let describe = |sub: &GUID| -> Result<IMFMediaType> {
                let t = api.media_type()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, both(w, h))?;
                t.SetUINT64(&MF_MT_FRAME_RATE, both(pictures, 1))?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, both(1, 1))?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                Ok(t)
            };
            let to = describe(&sub).and_then(|to| {
                to.SetUINT32(&MF_MT_AVG_BITRATE, bits)?;
                if sub == MFVideoFormat_H264 {
                    to.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32)?;
                }
                Ok(to)
            });
            // First what comes out, then what goes in.
            at("kimenet", to.and_then(|to| transform.SetOutputType(0, &to, 0)))?;
            at("bemenet", describe(&MFVideoFormat_NV12).and_then(|t| transform.SetInputType(0, &t, 0)))?;
            let info = at("adatok", transform.GetOutputStreamInfo(0))?;
            let gives = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
            at("indítás", transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0))?;
            at("kezdés", transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0))?;
            let name = if events.is_some() { card.as_ref().map(|c| c.name.clone()) } else { None };
            Ok(Encoder {
                api,
                transform,
                events,
                settings,
                wanted: 0,
                size: (w as usize, h as usize),
                length: 10_000_000 / i64::from(pictures),
                gives_samples: info.dwFlags & gives as u32 != 0,
                room: info.cbSize.max(1 << 20),
                pairs: Vec::new(),
                name: name.unwrap_or("Windows".into()),
                _card: card,
            })
        }
    }

    /// One packet, if there is any.
    fn take(&mut self, give: &mut Give) -> std::result::Result<bool, String> {
        for _ in 0..4 {
            let own = if self.gives_samples { None } else { Some(at("hely", self.api.room(self.room))?) };
            let mut out = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(own), ..Default::default() }];
            let mut status = 0;
            // SAFETY: one stream with one place for a sample.
            let r = unsafe { self.transform.ProcessOutput(0, &mut out, &mut status) };
            let [o] = out;
            let (sample, events) = (ManuallyDrop::into_inner(o.pSample), ManuallyDrop::into_inner(o.pEvents));
            drop(events);
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        let (pts, key, data) = at("csomag", read(&s))?;
                        give(pts, key, data);
                    }
                    return Ok(true);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(false),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // It only wants to say more about the same thing.
                    // SAFETY: gives back what it has offered.
                    unsafe {
                        let t = self.transform.GetOutputAvailableType(0, 0);
                        at("új kimenet", t.and_then(|t| self.transform.SetOutputType(0, &t, 0)))?;
                    }
                    // Then it says once more that it has something.
                    if self.events.is_some() {
                        return Ok(false);
                    }
                }
                Err(e) => return at("csomag kérése", Err(e)),
            }
        }
        Err("csomag helyett csak változás jön".into())
    }

    /// Deals with what it says, until `done` says so. Without `wait` only with
    /// what it has said already.
    fn listen(
        &mut self,
        wait: bool,
        give: &mut Give,
        done: impl Fn(&Encoder, MF_EVENT_TYPE) -> bool,
    ) -> std::result::Result<(), String> {
        let Some(events) = self.events.clone() else { return Ok(()) };
        loop {
            let how = if wait { Default::default() } else { MF_EVENT_FLAG_NO_WAIT };
            // SAFETY: asks for the next event and for what it is.
            let kind = match unsafe { events.GetEvent(how) } {
                Ok(e) => MF_EVENT_TYPE(at("esemény", unsafe { e.GetType() })? as i32),
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return at("esemény", Err(e)),
            };
            if kind == METransformNeedInput {
                self.wanted += 1;
            } else if kind == METransformHaveOutput {
                self.take(give)?;
            } else if kind == MEError {
                return Err("a kódoló hibát jelez".into());
            }
            if done(self, kind) {
                return Ok(());
            }
        }
    }
}

/// Time, whether it is a key, and bytes.
fn read(s: &IMFSample) -> Result<(i64, bool, Vec<u8>)> {
    // SAFETY: a sample of the encoder; its memory has the length that the call
    // says, and is only read while it is locked.
    unsafe {
        let key = s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        let b = s.ConvertToContiguousBuffer()?;
        let (mut at, mut n) = (null_mut(), 0);
        b.Lock(&mut at, None, Some(&mut n))?;
        let data = std::slice::from_raw_parts(at.cast_const(), n as usize).to_vec();
        b.Unlock()?;
        Ok((s.GetSampleTime()? / 10, key, data))
    }
}

impl Coding for Encoder {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn push(&mut self, pts: i64, key: bool, planes: &[u8], give: &mut Give) -> std::result::Result<(), String> {
        let (w, h) = self.size;
        let (bright, colors) = planes.split_at_checked(w * h).ok_or("csonka kép")?;
        let (us, vs) = colors.split_at_checked(w * h / 4).ok_or("csonka kép")?;
        self.pairs.clear();
        self.pairs.extend_from_slice(bright);
        self.pairs.extend(us.iter().zip(vs).flat_map(|(u, v)| [*u, *v]));
        if self.events.is_some() && self.wanted == 0 {
            self.listen(true, give, |e, _| e.wanted > 0)?;
        }
        if key && let Some(s) = &self.settings {
            // SAFETY: a number for a setting. Without it there is a key every
            // few seconds anyway.
            let _ = unsafe { s.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32)) };
        }
        let s = at("minta", self.api.sample(pts, &self.pairs))?;
        // SAFETY: a whole picture for the only stream.
        let r = unsafe { s.SetSampleDuration(self.length).and_then(|()| self.transform.ProcessInput(0, &s, 0)) };
        at("kép átadása", r)?;
        if self.events.is_some() {
            self.wanted -= 1;
            return self.listen(false, give, |_, _| false);
        }
        while self.take(give)? {}
        Ok(())
    }

    fn drain(&mut self, give: &mut Give) -> std::result::Result<(), String> {
        // SAFETY: messages without data.
        let tell = |t: &IMFTransform, m| at("vége", unsafe { t.ProcessMessage(m, 0) });
        tell(&self.transform, MFT_MESSAGE_NOTIFY_END_OF_STREAM)?;
        tell(&self.transform, MFT_MESSAGE_COMMAND_DRAIN)?;
        if self.events.is_some() {
            self.listen(true, give, |_, kind| kind == METransformDrainComplete)?;
            self.wanted = 0;
        } else {
            while self.take(give)? {}
        }
        tell(&self.transform, MFT_MESSAGE_NOTIFY_START_OF_STREAM)
    }
}
