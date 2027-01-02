//! Images. Pages keep only the compressed bytes; pixels exist at the size they
//! are shown in, inside one cache with a fixed budget for the whole process.

use crate::css::shape::Rows;
use crate::flipbook::Motion;
use crate::media::player::Surface;
use crate::media::still;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, imageops};
use resvg::{tiny_skia, usvg};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

/// A compressed image with known dimensions.
#[derive(Debug)]
pub struct ImageData {
    id: u64,
    /// PNG, JPEG, GIF, WebP or SVG source.
    bytes: Vec<u8>,
    vector: bool,
    /// Size in CSS pixels, after applying the EXIF orientation.
    pub width: u32,
    pub height: u32,
    /// Set if this is no file but a drawing that a script goes on changing.
    live: Option<Live>,
    /// Set if the file has several frames.
    pub(crate) motion: Option<Motion>,
    /// A picture of something that moves: there is no time to wait for it.
    hurry: bool,
    /// What makes the frames, if it is a drawing that moves.
    drawing: Option<Moving>,
    /// One of its units is always a CSS pixel, however large the box is.
    free: bool,
}

#[derive(Debug, Default)]
struct Live {
    /// A film instead of a drawing.
    film: Option<Arc<Surface>>,
    /// A page in a frame.
    frame: Option<Arc<crate::frame::Surface>>,
    now: Mutex<Option<Arc<Bitmap>>>,
    /// The same in the size it was last shown in.
    scaled: Mutex<Option<(Arc<Bitmap>, Arc<Bitmap>)>>,
}

struct Moving(Mutex<Option<crate::svg::Moving>>);

impl std::fmt::Debug for Moving {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Moving")
    }
}

/// Decoded pixels, premultiplied 0xAARRGGBB.
#[derive(Clone, Debug)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
    pub opaque: bool,
}

fn reader(bytes: &[u8]) -> Option<ImageReader<Cursor<&[u8]>>> {
    let mut r = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    r.limits(limited());
    Some(r)
}

/// Pixels in one picture.
const MOST: u64 = 1 << 28;

/// What a file may ask for.
pub(crate) fn limited() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(65_535);
    limits.max_image_height = Some(65_535);
    limits.max_alloc = Some(256 << 20);
    limits
}

static NEXT: AtomicU64 = AtomicU64::new(0);

impl ImageData {
    pub fn new(mut bytes: Vec<u8>) -> Option<ImageData> {
        if let Some(size) = svg_size(&bytes) {
            let (width, height) = (size.0.ceil().max(1.0) as u32, size.1.ceil().max(1.0) as u32);
            bytes.shrink_to_fit();
            return Some(ImageData {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                bytes,
                vector: true,
                width,
                height,
                live: None,
                motion: None,
                hurry: false,
                drawing: None,
                free: false,
            });
        }
        if still::is_avif(&bytes) {
            let (width, height) = still::size(&bytes)?;
            return Some(ImageData::still(bytes, width, height));
        }
        let mut d = reader(&bytes)?.into_decoder().ok()?;
        let (mut width, mut height) = d.dimensions();
        use image::metadata::Orientation as O;
        if matches!(d.orientation(), Ok(O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH)) {
            std::mem::swap(&mut width, &mut height);
        }
        drop(d);
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MOST {
            return None;
        }
        Some(ImageData::still(bytes, width, height))
    }

    /// A file with pixels.
    fn still(mut bytes: Vec<u8>, width: u32, height: u32) -> ImageData {
        bytes.shrink_to_fit();
        let motion = crate::flipbook::moves(&bytes).then(Motion::default);
        ImageData {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            bytes,
            vector: false,
            width,
            height,
            live: None,
            motion,
            hurry: false,
            drawing: None,
            free: false,
        }
    }

    pub fn free(self, free: bool) -> ImageData {
        ImageData { free, ..self }
    }

    pub(crate) fn is_drawing(&self) -> bool {
        self.drawing.is_some()
    }

    /// Lends what makes its frames, or takes it back.
    pub(crate) fn drawing(&self, back: Option<crate::svg::Moving>) -> Option<crate::svg::Moving> {
        let mut l = self.drawing.as_ref()?.0.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut l, back)
    }

    pub fn moving(self, m: crate::svg::Moving) -> ImageData {
        ImageData { drawing: Some(Moving(Mutex::new(Some(m)))), motion: Some(Motion::default()), ..self }
    }

    pub fn hurried(self, hurry: bool) -> ImageData {
        ImageData { hurry, ..self }
    }

    /// Whether its pixels may change.
    pub fn is_live(&self) -> bool {
        self.live.is_some() || self.motion.is_some()
    }

    /// Whether it changes by itself, but nothing around it.
    pub fn moves(&self) -> bool {
        self.motion.is_some()
    }

    /// The pixels as the file has them, with alpha apart from the colours.
    pub(crate) fn straight(&self) -> Option<image::RgbaImage> {
        if still::is_avif(&self.bytes) {
            return still::decode(&self.bytes);
        }
        let mut d = reader(&self.bytes)?.into_decoder().ok()?;
        let orientation = d.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img = DynamicImage::from_decoder(d).ok()?;
        img.apply_orientation(orientation);
        Some(img.into_rgba8())
    }

    /// Its pixels in a square of this size, straight RGBA.
    pub fn small(&self, side: u32) -> Option<Vec<u8>> {
        let k = (side as f32 / self.width.max(1) as f32).min(side as f32 / self.height.max(1) as f32);
        let of = |n: u32| ((n as f32 * k).round() as u32).clamp(1, side);
        let b = self.decode(of(self.width), of(self.height), 1.0)?;
        let mut out = vec![0; (side * side * 4) as usize];
        let (x0, y0) = ((side - b.width.min(side)) / 2, (side - b.height.min(side)) / 2);
        for (i, p) in b.pixels.iter().enumerate() {
            let (x, y) = (i as u32 % b.width + x0, i as u32 / b.width + y0);
            if x < side && y < side && p >> 24 > 0 {
                let a = p >> 24;
                let c = |s: u32| ((p >> s & 255) * 255 / a).min(255) as u8;
                let at = ((y * side + x) * 4) as usize;
                out[at..at + 4].copy_from_slice(&[c(16), c(8), c(0), a as u8]);
            }
        }
        Some(out)
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// A drawing, empty at first.
    pub fn live(width: u32, height: u32) -> ImageData {
        let live = Some(Live::default());
        ImageData {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            bytes: Vec::new(),
            vector: false,
            width,
            height,
            live,
            motion: None,
            hurry: false,
            drawing: None,
            free: false,
        }
    }

    /// A film of this size.
    pub fn film(width: u32, height: u32, surface: Arc<Surface>) -> ImageData {
        let mut d = ImageData::live(width, height);
        d.live = Some(Live { film: Some(surface), ..Live::default() });
        d
    }

    /// The place of a frame. It has no size of its own.
    pub fn frame(surface: Arc<crate::frame::Surface>) -> ImageData {
        let mut d = ImageData::live(300, 150);
        d.live = Some(Live { frame: Some(surface), ..Live::default() });
        d
    }

    pub fn inner_page(&self) -> Option<&Arc<crate::frame::Surface>> {
        self.live.as_ref()?.frame.as_ref()
    }

    /// Where a film shows its pictures, if this is one.
    pub fn surface(&self) -> Option<&Arc<Surface>> {
        self.live.as_ref()?.film.as_ref()
    }

    /// Replaces the pixels of a drawing.
    pub fn show(&self, b: Arc<Bitmap>) {
        if let Some(l) = &self.live {
            *l.now.lock().unwrap_or_else(PoisonError::into_inner) = Some(b).filter(|b| b.width > 0);
        }
    }

    /// The pixels of a drawing.
    pub fn current(&self) -> Option<Arc<Bitmap>> {
        self.live.as_ref()?.now.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn current_at(&self, w: u32, h: u32) -> Option<Arc<Bitmap>> {
        let b = self.current()?;
        if (b.width, b.height) == (w, h) {
            return Some(b);
        }
        let mut scaled = self.live.as_ref()?.scaled.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((from, to)) = &*scaled
            && Arc::ptr_eq(from, &b)
            && (to.width, to.height) == (w, h)
        {
            return Some(to.clone());
        }
        let raw = b.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        let small = imageops::resize(
            &image::RgbaImage::from_raw(b.width, b.height, raw)?,
            w,
            h,
            imageops::FilterType::Triangle,
        );
        let pixels = small.pixels().map(|p| u32::from_le_bytes(p.0)).collect();
        let to = Arc::new(Bitmap { width: w, height: h, pixels, opaque: b.opaque });
        *scaled = Some((b, to.clone()));
        Some(to)
    }

    pub fn memory(&self) -> usize {
        self.bytes.len()
    }

    /// The file as a `data:` address, for embedding into a drawing.
    pub fn data_url(&self) -> String {
        let mime = match self.bytes.as_slice() {
            _ if self.vector => "svg+xml",
            [0x89, ..] => "png",
            [0xFF, ..] => "jpeg",
            [b'G', ..] => "gif",
            _ => "webp",
        };
        format!("data:image/{mime};base64,{}", crate::net::encode_base64(&self.bytes))
    }

    /// Which part of each row is less see-through than that, if the picture is
    /// this large.
    pub fn rows(&self, w: f32, h: f32, threshold: f32) -> Option<Arc<Rows>> {
        type Known = Vec<((u64, u32, u32, u32), Arc<Rows>)>;
        static KNOWN: Mutex<Known> = Mutex::new(Vec::new());
        let size = |v: f32| v.round().clamp(0.0, 4096.0) as u32;
        let (w, h) = (size(w), size(h));
        if w == 0 || h == 0 || self.live.is_some() {
            return None;
        }
        let key = (self.id, w, h, threshold.to_bits());
        let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, r)) = known().iter().find(|k| k.0 == key) {
            return Some(r.clone());
        }
        let b = self.decode(w, h, 1.0)?;
        let is_in = |p: &u32| (p >> 24) as f32 > threshold * 255.0;
        let row = |r: &[u32]| {
            let from = r.iter().position(is_in)?;
            Some((from as f32, r.iter().rposition(is_in)? as f32 + 1.0))
        };
        let rows = Arc::new(Rows(b.pixels.chunks_exact(b.width.max(1) as usize).map(row).collect()));
        let mut all = known();
        if all.len() >= 64 {
            all.remove(0);
        }
        all.push((key, rows.clone()));
        Some(rows)
    }

    fn decode(&self, w: u32, h: u32, scale: f32) -> Option<Bitmap> {
        if self.vector {
            return draw_svg(&self.bytes, w, h, self.free, scale);
        }
        Some(finished(self.straight()?, w, h))
    }
}

/// Which of `from` pixels make each of `to`: the first one, and their weights,
/// which are 1 << 14 together. Those in the middle count most.
fn weights(from: u32, to: u32) -> Vec<(usize, Vec<i32>)> {
    let ratio = f64::from(from) / f64::from(to);
    let one = |i: u32| {
        let middle = (f64::from(i) + 0.5) * ratio;
        let first = (middle - ratio).floor().max(0.0) as u32;
        let end = ((middle + ratio).ceil() as u32).min(from);
        let all: Vec<f64> =
            (first..end).map(|k| (1.0 - (f64::from(k) + 0.5 - middle).abs() / ratio).max(0.0)).collect();
        let sum: f64 = all.iter().sum();
        let mut out: Vec<i32> = all.iter().map(|w| (w / sum * f64::from(1 << 14)).round() as i32).collect();
        // What rounding has left goes to the largest.
        let rest = (1 << 14) - out.iter().sum::<i32>();
        if let Some(most) = out.iter_mut().max() {
            *most += rest;
        }
        (first as usize, out)
    };
    (0..to).map(one).collect()
}

/// The picture in a size that is not larger in any direction.
fn smaller(p: &image::RgbaImage, w: u32, h: u32) -> image::RgbaImage {
    let (columns, rows) = (weights(p.width(), w), weights(p.height(), h));
    let source = p.as_raw().as_chunks::<4>().0;
    let (from, to) = (p.width() as usize, w as usize);
    // Rows first, but only those that are needed, with six more bits.
    let mut wide: Vec<[i32; 4]> = vec![[0; 4]; from];
    let mut out = Vec::with_capacity(to * h as usize * 4);
    for (first, parts) in &rows {
        wide.fill([0; 4]);
        for (k, weight) in parts.iter().enumerate() {
            let row = &source[(first + k) * from..][..from];
            for (sum, p) in wide.iter_mut().zip(row) {
                for c in 0..4 {
                    sum[c] += i32::from(p[c]) * weight;
                }
            }
        }
        wide.iter_mut().flatten().for_each(|v| *v = (*v + 128) >> 8);
        for (first, parts) in &columns {
            let mut sum = [1 << 19; 4];
            for (p, weight) in wide[*first..].iter().zip(parts) {
                for c in 0..4 {
                    sum[c] += p[c] * weight;
                }
            }
            out.extend(sum.map(|v| (v >> 20).clamp(0, 255) as u8));
        }
    }
    image::RgbaImage::from_raw(w, h, out).unwrap_or_default()
}

/// Straight RGBA in the size that is wanted, as it is painted.
pub(crate) fn finished(mut rgba: image::RgbaImage, w: u32, h: u32) -> Bitmap {
    // Premultiply first: resizing must not bleed colour out of clear pixels.
    let mut opaque = true;
    for p in rgba.pixels_mut() {
        let a = p.0[3] as u32;
        if a != 255 {
            opaque = false;
            for c in &mut p.0[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
    if (rgba.width(), rgba.height()) != (w, h) {
        let up = w > rgba.width() || h > rgba.height();
        rgba = if up { imageops::resize(&rgba, w, h, imageops::FilterType::CatmullRom) } else { smaller(&rgba, w, h) };
    }
    let pixels = rgba
        .pixels()
        .map(|p| {
            let [r, g, b, a] = p.0.map(u32::from);
            a << 24 | r.min(a) << 16 | g.min(a) << 8 | b.min(a)
        })
        .collect();
    Bitmap { width: w, height: h, pixels, opaque }
}

fn parse_svg(bytes: &[u8]) -> Option<usvg::Tree> {
    let head = &bytes[..bytes.len().min(1024)];
    let head = String::from_utf8_lossy(head);
    let text = head.trim_start_matches('\u{feff}').trim_start();
    if !text.starts_with('<') || !text.contains("<svg") && !text.starts_with("<?xml") && !text.starts_with("<!") {
        return None;
    }
    // The parser gets hostile files; a panic in it must stay in here.
    let parse = || usvg::Tree::from_data(bytes, &usvg::Options::default(), &usvg::Resolvers::default()).ok();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(parse)).ok()?
}

pub(crate) fn svg_size(bytes: &[u8]) -> Option<(f32, f32)> {
    let s = parse_svg(bytes)?.size();
    Some((s.width(), s.height()))
}

/// A drawing of ours with another size of what it is drawn on.
fn resized(bytes: &[u8], w: f32, h: f32) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes);
    // They come before all other attributes, see `svg::serialize`.
    let (Some(a), Some(b)) = (text.find(" width=\""), text.find(" height=\"")) else { return bytes.to_vec() };
    let end = text[b + 9..].find('"').map_or(b, |e| b + 9 + e + 1);
    format!("{} width=\"{w}\" height=\"{h}\"{}", &text[..a], &text[end..]).into_bytes()
}

/// `free`: one of its units is as large as one of the page, which has `dots`
/// pixels. Otherwise that follows from the size.
pub(crate) fn draw_svg(bytes: &[u8], w: u32, h: u32, free: bool, dots: f32) -> Option<Bitmap> {
    let scale = free.then_some(dots);
    let sized;
    let bytes = match scale {
        Some(k) => {
            sized = resized(bytes, w as f32 / k, h as f32 / k);
            &sized[..]
        }
        None => bytes,
    };
    let tree = parse_svg(bytes)?;
    let mut map = tiny_skia::Pixmap::new(w, h)?;
    let (mut sx, mut sy) = (w as f32 / tree.size().width(), h as f32 / tree.size().height());
    let mut offset = (0.0, 0.0);
    // Drawings keep their proportions unless they ask to be stretched.
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
    let ratio = head.split_once("preserveAspectRatio=\"").and_then(|(_, r)| r.split('"').next()).unwrap_or_default();
    if let Some(k) = scale {
        (sx, sy) = (k, k);
    } else if !ratio.contains("none") {
        let k = if ratio.contains("slice") { sx.max(sy) } else { sx.min(sy) };
        let at = |min: &str, max: &str, room: f32| {
            if ratio.contains(min) {
                0.0
            } else if ratio.contains(max) {
                room
            } else {
                room / 2.0
            }
        };
        offset = (
            at("xMin", "xMax", w as f32 - tree.size().width() * k),
            at("YMin", "YMax", h as f32 - tree.size().height() * k),
        );
        (sx, sy) = (k, k);
    }
    let steady = crate::svg::with_steady_lines(&String::from_utf8_lossy(bytes), sx.min(sy) / dots.max(1e-6));
    let tree = steady.and_then(|s| parse_svg(s.as_bytes())).unwrap_or(tree);
    resvg::render(&tree, tiny_skia::Transform::from_row(sx, 0.0, 0.0, sy, offset.0, offset.1), &mut map.as_mut());
    Some(from_pixmap(map))
}

pub fn from_pixmap(map: tiny_skia::Pixmap) -> Bitmap {
    let one = |p: &[u8; 4]| u32::from(p[3]) << 24 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]);
    let pixels = map.data().as_chunks::<4>().0.iter().map(one).collect();
    Bitmap { width: map.width(), height: map.height(), pixels, opaque: false }
}

/// Turns straight RGBA pixels into a file. Returns its type as well, which is
/// PNG if the wanted one is not known.
pub fn encode(w: u32, h: u32, rgba: Vec<u8>, kind: &str, quality: f64) -> Option<(&'static str, Vec<u8>)> {
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let mut out = Vec::new();
    if kind.eq_ignore_ascii_case("image/jpeg") {
        let quality = if (0.0..=1.0).contains(&quality) { quality } else { 0.92 };
        let mut rgb = image::RgbImage::new(w, h);
        for (to, from) in rgb.pixels_mut().zip(img.pixels()) {
            // Clear becomes black.
            to.0 = std::array::from_fn(|i| (u32::from(from.0[i]) * u32::from(from.0[3]) / 255) as u8);
        }
        let quality = (quality * 100.0).round().max(1.0) as u8;
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&rgb).ok()?;
        return Some(("image/jpeg", out));
    }
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).ok()?;
    Some(("image/png", out))
}

/// A PNG file of red, green, blue and coverage.
pub fn png_of((width, height): (u32, u32), rgba: Vec<u8>) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).ok()?;
    Some(out)
}

/// Encodes a canvas (0x00RRGGBB) as PNG.
pub fn encode_png(width: u32, height: u32, pixels: &[u32]) -> Result<Vec<u8>, String> {
    let rgb = pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let img = image::RgbImage::from_raw(width, height, rgb).ok_or("hibás képméret")?;
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out)
}

type Key = (u64, u32, u32);

struct Entry {
    image: Weak<ImageData>,
    bitmap: Option<Arc<Bitmap>>,
    last_used: u64,
}

#[derive(Default)]
struct State {
    entries: HashMap<Key, Entry>,
    bytes: usize,
    clock: u64,
    pending: HashSet<Key>,
    queue: Vec<(Key, Arc<ImageData>)>,
    workers: usize,
    /// How many bitmaps have come so far.
    come: u64,
}

type Wake = Arc<dyn Fn() + Send + Sync>;
type Moved = (Option<Wake>, Option<Sender<Arc<ImageData>>>);

/// Decoded bitmaps of all tabs, evicted least recently used first.
pub struct ImageCache {
    state: Mutex<State>,
    ready: Condvar,
    budget: AtomicUsize,
    /// Called on a worker thread after a background decode.
    wake: Mutex<Option<Wake>>,
    /// Called when pictures that move have another frame, and the way to the
    /// thread that shows them, if there is one.
    moved: Mutex<Moved>,
    /// Device pixels of a CSS pixel, as bits of an `f32`.
    scale: AtomicU32,
}

impl ImageCache {
    pub fn new(budget: usize) -> Arc<Self> {
        Arc::new(ImageCache {
            state: Mutex::default(),
            ready: Condvar::new(),
            budget: AtomicUsize::new(budget),
            wake: Mutex::new(None),
            moved: Mutex::default(),
            scale: AtomicU32::new(1f32.to_bits()),
        })
    }

    fn scale(&self) -> f32 {
        f32::from_bits(self.scale.load(Ordering::Relaxed))
    }

    /// How many bytes of bitmaps are kept.
    pub fn set_budget(&self, bytes: usize) {
        self.budget.store(bytes, Ordering::Relaxed);
    }

    pub fn set_scale(&self, scale: f32) {
        self.scale.store(scale.to_bits(), Ordering::Relaxed);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes [`get`](Self::get) return immediately and call `wake` once the
    /// bitmap is there. Without this, decoding happens in place.
    pub fn decode_in_background(&self, wake: impl Fn() + Send + Sync + 'static) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(wake));
    }

    /// Pictures with several frames show them all, and `moved` is called for
    /// each. Without this only the first one is there.
    pub fn move_pictures(&self, moved: impl Fn() + Send + Sync + 'static) {
        self.moved.lock().unwrap_or_else(PoisonError::into_inner).0 = Some(Arc::new(moved));
    }

    /// The current frame of a picture that moves.
    fn frame(&self, img: &Arc<ImageData>, w: u32, h: u32) -> Option<Arc<Bitmap>> {
        let motion = img.motion.as_ref()?;
        let mut l = self.moved.lock().unwrap_or_else(PoisonError::into_inner);
        let tell = l.0.clone()?;
        let (now, is_new) = motion.ask(w, h);
        if is_new && l.1.as_ref().is_none_or(|s| s.send(img.clone()).is_err()) {
            let (tx, rx) = channel();
            let _ = tx.send(img.clone());
            let read = move || crate::flipbook::read(&rx, &*tell);
            if std::thread::Builder::new().name("image-frames".into()).spawn(read).is_ok() {
                l.1 = Some(tx);
            }
        }
        now
    }

    /// Runs `f`, for which [`get`](Self::get) waits for the bitmaps.
    pub fn patiently<T>(&self, f: impl FnOnce() -> T) -> T {
        let lock = || self.wake.lock().unwrap_or_else(PoisonError::into_inner);
        let wake = lock().take();
        let result = f();
        *lock() = wake;
        result
    }

    /// Drops all bitmaps; they are decoded again when needed.
    pub fn forget(&self) {
        let mut s = self.lock();
        s.entries = Default::default();
        s.bytes = 0;
    }

    /// How many bitmaps have come so far, if none is on its way.
    pub fn settled(&self) -> Option<u64> {
        let s = self.lock();
        s.pending.is_empty().then_some(s.come)
    }

    pub fn stats(&self) -> (usize, usize) {
        let s = self.lock();
        (s.entries.len(), s.bytes)
    }

    pub fn get(self: &Arc<Self>, img: &Arc<ImageData>, w: u32, h: u32) -> Option<Arc<Bitmap>> {
        // A page may stretch an image to any size; do not follow it into gigabytes.
        if w == 0 || h == 0 || w as u64 * h as u64 > 64 << 20 {
            return None;
        }
        if img.live.is_some() {
            return img.current_at(w, h);
        }
        if let Some(b) = self.frame(img, w, h) {
            return Some(b);
        }
        let key = (img.id, w, h);
        let mut s = self.lock();
        s.clock += 1;
        let clock = s.clock;
        if let Some(e) = s.entries.get_mut(&key) {
            e.last_used = clock;
            return e.bitmap.clone();
        }
        let wake = self.wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let small = u64::from(w) * u64::from(h) <= 256 * 256;
        let Some(wake) = wake.filter(|_| !(img.hurry && small)) else {
            drop(s);
            let decode = std::panic::AssertUnwindSafe(|| img.decode(w, h, self.scale()));
            let b = std::panic::catch_unwind(decode).ok().flatten().map(Arc::new);
            self.insert(img, key, b.clone());
            return b;
        };
        if s.pending.insert(key) {
            s.queue.push((key, img.clone()));
            if s.workers < 2 {
                s.workers += 1;
                let this = self.clone();
                let spawned = std::thread::Builder::new().name("image-decode".into()).spawn(move || this.work(wake));
                if spawned.is_err() {
                    s.workers -= 1;
                }
            }
            self.ready.notify_one();
        }
        None
    }

    /// Like [`get`](Self::get), but waits for the pixels.
    pub fn get_now(self: &Arc<Self>, img: &Arc<ImageData>, w: u32, h: u32) -> Option<Arc<Bitmap>> {
        if let Some(b) = self.lock().entries.get(&(img.id, w, h)) {
            return b.bitmap.clone();
        }
        if w == 0 || h == 0 || w as u64 * h as u64 > 64 << 20 {
            return None;
        }
        if img.live.is_some() {
            return img.current_at(w, h);
        }
        let decode = || img.decode(w, h, self.scale());
        let b = std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode)).ok().flatten().map(Arc::new);
        self.insert(img, (img.id, w, h), b.clone());
        b
    }

    fn work(self: Arc<Self>, wake: Wake) {
        let mut s = self.lock();
        loop {
            // Newest first: that is what the user is looking at.
            if let Some((key, img)) = s.queue.pop() {
                drop(s);
                let bitmap =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| img.decode(key.1, key.2, self.scale())));
                self.insert(&img, key, bitmap.ok().flatten().map(Arc::new));
                wake();
                s = self.lock();
                continue;
            }
            let (guard, timeout) =
                self.ready.wait_timeout(s, std::time::Duration::from_secs(5)).unwrap_or_else(PoisonError::into_inner);
            s = guard;
            if timeout.timed_out() && s.queue.is_empty() {
                s.workers -= 1; // idle threads cost memory too
                return;
            }
        }
    }

    fn insert(&self, image: &Arc<ImageData>, key: Key, bitmap: Option<Arc<Bitmap>>) {
        let mut s = self.lock();
        s.pending.remove(&key);
        s.come += 1;
        s.bytes += bitmap.as_ref().map_or(0, |b| b.pixels.len() * 4);
        s.clock += 1;
        let last_used = s.clock;
        if last_used.is_multiple_of(16) {
            // Nobody will ask for these again.
            s.entries.retain(|_, e| e.image.strong_count() > 0);
            s.bytes = s.entries.values().filter_map(|e| e.bitmap.as_ref()).map(|b| b.pixels.len() * 4).sum();
            s.bytes += bitmap.as_ref().map_or(0, |b| b.pixels.len() * 4);
        }
        let image = Arc::downgrade(image);
        if let Some(old) = s.entries.insert(key, Entry { image, bitmap, last_used }) {
            s.bytes -= old.bitmap.map_or(0, |b| b.pixels.len() * 4);
        }
        let budget = self.budget.load(Ordering::Relaxed);
        while s.bytes > budget && s.entries.len() > 1 {
            let Some(oldest) = s.entries.iter().filter(|(k, _)| **k != key).min_by_key(|(_, e)| e.last_used) else {
                break;
            };
            let k = *oldest.0;
            if let Some(e) = s.entries.remove(&k) {
                s.bytes -= e.bitmap.map_or(0, |b| b.pixels.len() * 4);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Arc<ImageData> {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(w, h, image::Rgba([255, 0, 0, 128])))
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("encode");
        Arc::new(ImageData::new(out).expect("valid png"))
    }

    #[test]
    fn rows_of_a_shape() {
        let i = image::RgbaImage::from_fn(4, 3, |x, y| image::Rgba([0, 0, 0, if x > y { 255 } else { 0 }]));
        let mut out = Vec::new();
        i.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).expect("encode");
        let r = ImageData::new(out).expect("valid png").rows(4.0, 3.0, 0.5).expect("rows");
        assert_eq!(r.0, [Some((1.0, 4.0)), Some((2.0, 4.0)), Some((3.0, 4.0))]);
        assert_eq!((r.extent(1.0, 3.0), r.extent(-5.0, 0.5)), (Some((2.0, 4.0)), Some((1.0, 4.0))));
        assert_eq!(
            (r.extent(3.0, 9.0), r.extent(-9.0, -1.0), r.extent(f32::NAN, f32::MAX)),
            (None, None, Some((1.0, 4.0)))
        );
        assert!(png(5, 5).rows(f32::NAN, 5.0, 0.5).is_none());
    }

    /// As the general way does it, only faster.
    #[test]
    fn smaller_pictures() {
        let from = image::RgbaImage::from_fn(113, 71, |x, y| {
            image::Rgba([(x * 7 % 256) as u8, (y * 11 % 256) as u8, ((x * y) % 256) as u8, (255 - x) as u8])
        });
        for (w, h) in [(56, 35), (113, 20), (1, 1), (112, 70), (3, 71), (113, 71)] {
            let (a, b) = (smaller(&from, w, h), imageops::resize(&from, w, h, imageops::FilterType::Triangle));
            assert_eq!(a.dimensions(), (w, h));
            let most = a.as_raw().iter().zip(b.as_raw()).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(most <= Some(2), "{w}x{h}: {most:?}");
        }
        let white = image::RgbaImage::from_pixel(97, 97, image::Rgba([255; 4]));
        assert!(smaller(&white, 31, 7).as_raw().iter().all(|v| *v == 255));
    }

    #[test]
    fn decodes_to_the_requested_size() {
        let c = ImageCache::new(1 << 20);
        let b = c.get(&png(100, 50), 10, 5).expect("bitmap");
        assert_eq!((b.width, b.height, b.pixels.len(), b.opaque), (10, 5, 50, false));
        assert_eq!(b.pixels[12], 0x8080_0000);
    }

    #[test]
    fn draws_svg() {
        let svg =
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 2 1'><path fill='#ff0000' d='M0 0h1v1H0z'/></svg>";
        let i = Arc::new(ImageData::new(svg.into()).expect("valid svg"));
        assert_eq!((i.width, i.height), (2, 1));
        let b = ImageCache::new(1 << 20).get(&i, 20, 20).expect("bitmap");
        // Centred vertically, because the proportions are kept.
        assert_eq!((b.pixels[0], b.pixels[10 * 20 + 2], b.pixels[10 * 20 + 15]), (0, 0xFFFF_0000, 0));
    }

    #[test]
    fn stays_within_the_budget() {
        let c = ImageCache::new(3 * 100 * 100 * 4);
        let imgs: Vec<_> = (0..10).map(|_| png(4, 4)).collect();
        for i in &imgs {
            c.get(i, 100, 100);
        }
        assert_eq!(c.stats(), (3, 120_000));
    }

    #[test]
    fn rejects_garbage() {
        assert!(ImageData::new(b"not an image".to_vec()).is_none());
    }
}
