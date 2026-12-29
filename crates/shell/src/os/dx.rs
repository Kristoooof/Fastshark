//! Hands the parts of films to the machine itself. What they are is found out
//! in `crate::dx`.

use super::film::{Card, at, code, nothing};
use crate::dx::{self, Form, Front, Job, Step};
use crate::film::{Backend, Raw, Show};
use fastshark_engine::media::Codec;
use std::collections::VecDeque;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_WAS_STILL_DRAWING;
use windows::core::{GUID, HRESULT, Interface, Result};

/// The driver is still at work on the pictures before.
const PENDING: HRESULT = HRESULT(0x8000_000A_u32 as i32);
/// Nothing is secret between the program and the driver.
const NO_SECRET: GUID = GUID::from_u128(0x1b81bed0_a0c7_11d3_b984_00c04f2e73c5);

fn profile(kind: Codec, is_deep: bool) -> Option<GUID> {
    Some(match (kind, is_deep) {
        (Codec::Vp9, false) => D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0,
        (Codec::Vp9, true) => D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2,
        (Codec::H265, false) => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
        (Codec::H265, true) => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
        (Codec::Av1, _) => D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
        _ => return None,
    })
}

fn format(is_deep: bool) -> DXGI_FORMAT {
    if is_deep { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 }
}

/// Everything that depends on the size of the pictures.
struct Made {
    decoder: ID3D11VideoDecoder,
    /// All places, one behind the other, and how the decoder reaches each.
    places: ID3D11Texture2D,
    views: Vec<ID3D11VideoDecoderOutputView>,
    copies: Copies,
}

/// Where the processor can read pictures. While it reads one, the machine is
/// at work on the next.
pub struct Copies {
    context: ID3D11DeviceContext,
    all: [ID3D11Texture2D; 2],
    /// Those that are on their way there, with the time and what is seen.
    waiting: VecDeque<(usize, i64, [u32; 4])>,
    /// Which one is next.
    next: usize,
    /// Width and height.
    size: (u32, u32),
    is_deep: bool,
}

impl Copies {
    pub fn new(card: &Card, (w, h): (u32, u32), is_deep: bool) -> Result<Copies> {
        let place = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format(is_deep),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let copy = || {
            let mut copy = None;
            // SAFETY: a valid description, and a place for the result.
            unsafe { card.device.CreateTexture2D(&place, None, Some(&mut copy))? };
            copy.ok_or_else(nothing)
        };
        let (all, context) = ([copy()?, copy()?], card.context.clone());
        Ok(Copies { context, all, waiting: VecDeque::new(), next: 0, size: (w, h), is_deep })
    }

    pub fn fits(&self, size: (u32, u32), is_deep: bool) -> bool {
        self.size == size && self.is_deep == is_deep
    }

    /// Sends a picture on its way: one of several in a texture of the same
    /// form.
    pub fn send(&mut self, from: &ID3D11Texture2D, index: u32, pts: i64, seen: [u32; 4], show: &mut Show) -> Said<()> {
        while self.waiting.len() == self.all.len() {
            self.read(true, show)?;
        }
        // SAFETY: two textures of the same form.
        unsafe {
            self.context.CopySubresourceRegion(&self.all[self.next], 0, 0, 0, 0, from, index, None);
            // Begins at once, and not only when somebody waits for it.
            self.context.Flush();
        }
        self.waiting.push_back((self.next, pts, seen));
        self.next = (self.next + 1) % self.all.len();
        Ok(())
    }

    /// Hands over the first picture that is on its way. `false` if there is
    /// none, or without `wait` if it has not arrived.
    pub fn read(&mut self, wait: bool, show: &mut Show) -> Said<bool> {
        let Some((i, pts, seen)) = self.waiting.front().copied() else { return Ok(false) };
        let copy = &self.all[i];
        let flags = if wait { 0 } else { D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32 };
        // SAFETY: the mapped memory has as many rows as the format says and is
        // only read before it is given back.
        let ok = unsafe {
            let mut to = D3D11_MAPPED_SUBRESOURCE::default();
            match self.context.Map(copy, 0, D3D11_MAP_READ, flags, Some(&mut to)) {
                Err(e) if !wait && e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(false),
                r => at("kép olvasása", r)?,
            }
            let (stride, rows) = (to.RowPitch as usize, self.size.1 as usize);
            let all = std::slice::from_raw_parts(to.pData.cast::<u8>().cast_const(), stride * (rows + rows / 2));
            let ok = dx::give(all, stride, rows, seen, self.is_deep, pts, show);
            self.context.Unmap(copy, 0);
            ok
        };
        self.waiting.pop_front();
        if ok { Ok(true) } else { Err(format!("a kép mérete: {:?}, {seen:?}", self.size)) }
    }

    /// Nobody wants those any more that are on their way.
    pub fn clear(&mut self) {
        self.waiting.clear();
    }
}

pub struct Direct {
    card: Rc<Card>,
    kind: Codec,
    front: Box<dyn Front>,
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    made: Option<Made>,
    /// Whether this one is there to find out whether the machine gets it
    /// right.
    is_trial: bool,
    /// Steps so far, to say where something went wrong.
    count: u32,
}

type Said<T> = std::result::Result<T, String>;

/// What the trials have shown: which card, codec and bits.
type Tried = Vec<((u32, i32), Codec, bool, Said<()>)>;
static TRIED: Mutex<Tried> = Mutex::new(Vec::new());

/// Lets the machine take a short film apart whose pictures are known.
pub fn try_out(card: &Rc<Card>, kind: Codec, is_deep: bool) -> Said<()> {
    let clip = dx::clip(kind, is_deep).ok_or("ismeretlen")?;
    let mut d = Direct::open(card.clone(), kind, true)?;
    dx::compare(kind, clip, &mut d)
}

/// How long pictures of this size take.
pub fn measure(card: &Rc<Card>, size: (u32, u32)) -> String {
    const COUNT: usize = 24;
    let go = || -> Said<String> {
        let film = crate::film::film(size, COUNT).ok_or("nincs próbafilm")?;
        let mut d = Direct::open(card.clone(), Codec::Vp9, true)?;
        let mut memory = crate::os::Memory::both(crate::film::shared_size(size.0, size.1)).ok_or("nincs memória")?;
        // The first time only makes everything ready.
        let mut round = |times: usize| -> Said<(Duration, Duration)> {
            let (mut seen, mut copying, start) = (0, Duration::ZERO, Instant::now());
            let mut keep = |_, w, h, raw: Raw| {
                let from = Instant::now();
                let ok = crate::film::write_down(&mut memory, 0, w, h, &raw).is_some();
                (seen, copying) = (seen + 1, copying + from.elapsed());
                ok
            };
            film.iter().cycle().take(COUNT * times).try_for_each(|s| d.push(0, s, &mut keep))?;
            d.drain(&mut keep)?;
            Ok((start.elapsed() / seen.max(1), copying / seen.max(1)))
        };
        round(1)?;
        let (all, copying) = round(5)?;
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        Ok(format!("{:.1} ms képenként, ebből másolás {:.1} ms", ms(all), ms(copying)))
    };
    go().unwrap_or_else(|e| e)
}

impl Direct {
    fn open(card: Rc<Card>, kind: Codec, is_trial: bool) -> Said<Direct> {
        let front = dx::front(kind).ok_or("ismeretlen")?;
        let device = at("videóegység", card.device.cast::<ID3D11VideoDevice>())?;
        let context = at("videóegység", card.context.cast::<ID3D11VideoContext>())?;
        Ok(Direct { card, kind, front, device, context, made: None, is_trial, count: 0 })
    }

    pub fn new(card: Rc<Card>, kind: Codec, (w, h): (u32, u32)) -> Said<Direct> {
        let d = Direct::open(card, kind, false)?;
        let guid = profile(kind, false).ok_or("ismeretlen")?;
        if d.config(&guid, w, h, false).is_err() {
            return Err("ezt a formátumot vagy méretet nem tudja".into());
        }
        d.trust(false)?;
        Ok(d)
    }

    fn trust(&self, is_deep: bool) -> Said<()> {
        if self.is_trial {
            return Ok(());
        }
        // Others wait meanwhile: the answer will be theirs as well.
        let mut tried = TRIED.lock().unwrap_or_else(PoisonError::into_inner);
        let about = (self.card.id, self.kind, is_deep);
        if let Some(known) = tried.iter().find(|t| (t.0, t.1, t.2) == about) {
            return known.3.clone();
        }
        let new = try_out(&self.card, self.kind, is_deep);
        tried.push((about.0, about.1, about.2, new.clone()));
        new
    }

    /// The way of speaking in which whole parts of films are handed over.
    fn config(
        &self,
        guid: &GUID,
        w: u32,
        h: u32,
        is_deep: bool,
    ) -> Result<(D3D11_VIDEO_DECODER_DESC, D3D11_VIDEO_DECODER_CONFIG)> {
        let format = format(is_deep);
        let about = D3D11_VIDEO_DECODER_DESC { Guid: *guid, SampleWidth: w, SampleHeight: h, OutputFormat: format };
        let mut found = None;
        // SAFETY: valid descriptions, and places for the results.
        unsafe {
            if !self.device.CheckVideoDecoderFormat(guid, format)?.as_bool() {
                return Err(nothing());
            }
            for i in 0..self.device.GetVideoDecoderConfigCount(&about)?.min(64) {
                let mut c = D3D11_VIDEO_DECODER_CONFIG::default();
                self.device.GetVideoDecoderConfig(&about, i, &mut c)?;
                if c.ConfigBitstreamRaw == 1 && (found.is_none() || c.guidConfigBitstreamEncryption == NO_SECRET) {
                    found = Some(c);
                }
            }
        }
        Ok((about, found.ok_or_else(nothing)?))
    }

    fn make(&self, form: Form) -> Result<Made> {
        let guid = profile(self.kind, form.is_deep).ok_or_else(nothing)?;
        let (about, config) = self.config(&guid, form.width, form.height, form.is_deep)?;
        let whole = if self.kind == Codec::Vp9 { 64 } else { 128 };
        let (w, h) = (form.width.next_multiple_of(whole), form.height.next_multiple_of(whole));
        let place = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: form.places.into(),
            Format: about.OutputFormat,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_DECODER.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        // SAFETY: valid descriptions, and places for the results.
        unsafe {
            let decoder = self.device.CreateVideoDecoder(&about, &config)?;
            let mut places = None;
            self.card.device.CreateTexture2D(&place, None, Some(&mut places))?;
            let places = places.ok_or_else(nothing)?;
            let mut views = Vec::new();
            for i in 0..form.places.into() {
                let how = D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC {
                    DecodeProfile: guid,
                    ViewDimension: D3D11_VDOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VDOV { ArraySlice: i } },
                };
                let mut view = None;
                self.device.CreateVideoDecoderOutputView(&places, &how, Some(&mut view))?;
                views.push(view.ok_or_else(nothing)?);
            }
            let copies = Copies::new(&self.card, (w, h), form.is_deep)?;
            Ok(Made { decoder, places, views, copies })
        }
    }

    fn put(
        &self,
        d: &ID3D11VideoDecoder,
        kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
        data: &[u8],
    ) -> Said<D3D11_VIDEO_DECODER_BUFFER_DESC> {
        let (mut size, mut to) = (0, null_mut());
        // SAFETY: the driver gives memory of the size that it says, which is
        // given back before anything else happens.
        unsafe {
            at("átadás", self.context.GetDecoderBuffer(d, kind, &mut size, &mut to))?;
            let fits = data.len() <= size as usize && !to.is_null();
            if fits {
                std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast(), data.len());
            }
            at("átadás", self.context.ReleaseDecoderBuffer(d, kind))?;
            if !fits {
                return Err(format!("a kép túl nagy: {} > {size}", data.len()));
            }
        }
        Ok(D3D11_VIDEO_DECODER_BUFFER_DESC { BufferType: kind, DataSize: data.len() as u32, ..Default::default() })
    }

    fn decode(&self, mut j: Job) -> Said<()> {
        let m = self.made.as_ref().ok_or("hiányzó méret")?;
        let view = m.views.get(usize::from(j.target)).ok_or("hiányzó hely")?;
        if j.from.iter().any(|p| *p == j.target || usize::from(*p) >= m.views.len()) {
            return Err("hiányzó kép".into());
        }
        // Drivers read a little further than the film goes.
        let more = j.data.len().next_multiple_of(128) - j.data.len();
        j.data.resize(j.data.len() + more, 0);
        if self.kind != Codec::Av1 {
            // The last part: its size stands before two more bytes.
            let from = j.parts.len().checked_sub(6).ok_or("üres kép")?;
            let size = j.parts[from..].first_chunk_mut::<4>().ok_or("üres kép")?;
            *size = (u32::from_le_bytes(*size) + more as u32).to_le_bytes();
        }
        let mut tries = 0;
        // SAFETY: objects of the system that belong together, in the documented
        // order.
        unsafe {
            loop {
                match self.context.DecoderBeginFrame(&m.decoder, view, 0, None) {
                    Ok(()) => break,
                    Err(e) if e.code() == PENDING && tries < 200 => {
                        tries += 1;
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => return at("kezdés", Err(e)),
                }
            }
        }
        let put = |kind, data: &[u8]| self.put(&m.decoder, kind, data);
        let all = || {
            let mut list = vec![put(D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS, &j.about)?];
            if let Some(w) = &j.weights {
                list.push(put(D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX, w)?);
            }
            list.push(put(D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, &j.data)?);
            list.push(put(D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL, &j.parts)?);
            // SAFETY: as above; the list describes what has been handed over.
            at("kibontás", unsafe { self.context.SubmitDecoderBuffers(&m.decoder, &list) })
        };
        let done = all();
        // SAFETY: as above. What has begun is ended in any case.
        let end = unsafe { self.context.DecoderEndFrame(&m.decoder) };
        done.and(at("befejezés", end))
    }

    fn read_all(&mut self, wait: bool, show: &mut Show) -> Said<()> {
        while let Some(m) = &mut self.made
            && m.copies.read(wait, show)?
        {}
        Ok(())
    }

    fn go(&mut self, steps: Vec<Step>, show: &mut Show) -> Said<()> {
        for s in steps {
            self.count += 1;
            match s {
                Step::Form(f) => {
                    self.trust(f.is_deep)?;
                    self.settle(show)?;
                    self.made = None;
                    self.made = Some(self.make(f).map_err(|e| format!("{f:?}: {}", code(&e)))?);
                }
                Step::Decode(j) => self.decode(*j).map_err(|e| format!("{e} ({}. lépés)", self.count))?,
                Step::Show { place, pts, seen } => {
                    let m = self.made.as_mut().ok_or("hiányzó méret")?;
                    m.copies.send(&m.places, place.into(), pts, seen, show)?;
                }
            }
        }
        Ok(())
    }
}

impl Backend for Direct {
    fn name(&self) -> String {
        self.card.name.clone()
    }

    fn push(&mut self, pts: i64, data: &[u8], show: &mut Show) -> Said<()> {
        let steps = self.front.feed(pts, data)?;
        self.go(steps, show)?;
        self.read_all(false, show)
    }

    fn settle(&mut self, show: &mut Show) -> Said<()> {
        self.read_all(true, show)
    }

    fn drain(&mut self, show: &mut Show) -> Said<()> {
        let steps = self.front.finish();
        self.go(steps, show)?;
        self.settle(show)
    }

    fn reset(&mut self) -> Said<()> {
        self.front.reset();
        if let Some(m) = &mut self.made {
            m.copies.clear();
        }
        Ok(())
    }
}
