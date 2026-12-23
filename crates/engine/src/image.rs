//! Images. Pages keep only the compressed bytes; pixels exist at the size they
//! are shown in, inside one cache with a fixed budget for the whole process.

use image::{DynamicImage, ImageDecoder, ImageReader, Limits, imageops};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// A compressed image with known dimensions.
#[derive(Debug)]
pub struct ImageData {
    id: u64,
    bytes: Vec<u8>,
    /// Size in CSS pixels, after applying the EXIF orientation.
    pub width: u32,
    pub height: u32,
}

/// Decoded pixels, premultiplied 0xAARRGGBB.
#[derive(Debug)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
    pub opaque: bool,
}

fn reader(bytes: &[u8]) -> Option<ImageReader<Cursor<&[u8]>>> {
    let mut r = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 << 20);
    r.limits(limits);
    Some(r)
}

impl ImageData {
    pub fn new(mut bytes: Vec<u8>) -> Option<ImageData> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut d = reader(&bytes)?.into_decoder().ok()?;
        let (mut width, mut height) = d.dimensions();
        use image::metadata::Orientation as O;
        if matches!(d.orientation(), Ok(O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH)) {
            std::mem::swap(&mut width, &mut height);
        }
        drop(d);
        if width == 0 || height == 0 {
            return None;
        }
        bytes.shrink_to_fit();
        Some(ImageData { id: NEXT.fetch_add(1, Ordering::Relaxed), bytes, width, height })
    }

    pub fn memory(&self) -> usize {
        self.bytes.len()
    }

    fn decode(&self, w: u32, h: u32) -> Option<Bitmap> {
        let mut d = reader(&self.bytes)?.into_decoder().ok()?;
        let orientation = d.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut img = DynamicImage::from_decoder(d).ok()?;
        img.apply_orientation(orientation);
        let mut rgba = img.into_rgba8();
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
            let filter = if up { imageops::FilterType::CatmullRom } else { imageops::FilterType::Triangle };
            rgba = imageops::resize(&rgba, w, h, filter);
        }
        let pixels = rgba
            .pixels()
            .map(|p| {
                let [r, g, b, a] = p.0.map(u32::from);
                a << 24 | r.min(a) << 16 | g.min(a) << 8 | b.min(a)
            })
            .collect();
        Some(Bitmap { width: w, height: h, pixels, opaque })
    }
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
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Decoded bitmaps of all tabs, evicted least recently used first.
pub struct ImageCache {
    state: Mutex<State>,
    ready: Condvar,
    budget: usize,
    /// Called on a worker thread after a background decode.
    wake: Mutex<Option<Wake>>,
}

impl ImageCache {
    pub fn new(budget: usize) -> Arc<Self> {
        Arc::new(ImageCache { state: Mutex::default(), ready: Condvar::new(), budget, wake: Mutex::new(None) })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes [`get`](Self::get) return immediately and call `wake` once the
    /// bitmap is there. Without this, decoding happens in place.
    pub fn decode_in_background(&self, wake: impl Fn() + Send + Sync + 'static) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(wake));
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
        let key = (img.id, w, h);
        let mut s = self.lock();
        s.clock += 1;
        let clock = s.clock;
        if let Some(e) = s.entries.get_mut(&key) {
            e.last_used = clock;
            return e.bitmap.clone();
        }
        let wake = self.wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let Some(wake) = wake else {
            drop(s);
            let b = img.decode(w, h).map(Arc::new);
            self.insert(key, b.clone());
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

    fn work(self: Arc<Self>, wake: Wake) {
        let mut s = self.lock();
        loop {
            // Newest first: that is what the user is looking at.
            if let Some((key, img)) = s.queue.pop() {
                drop(s);
                let bitmap = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| img.decode(key.1, key.2)));
                self.insert(key, bitmap.ok().flatten().map(Arc::new));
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

    fn insert(&self, key: Key, bitmap: Option<Arc<Bitmap>>) {
        let mut s = self.lock();
        s.pending.remove(&key);
        s.bytes += bitmap.as_ref().map_or(0, |b| b.pixels.len() * 4);
        s.clock += 1;
        let last_used = s.clock;
        if let Some(old) = s.entries.insert(key, Entry { bitmap, last_used }) {
            s.bytes -= old.bitmap.map_or(0, |b| b.pixels.len() * 4);
        }
        while s.bytes > self.budget && s.entries.len() > 1 {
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
    fn decodes_to_the_requested_size() {
        let c = ImageCache::new(1 << 20);
        let b = c.get(&png(100, 50), 10, 5).expect("bitmap");
        assert_eq!((b.width, b.height, b.pixels.len(), b.opaque), (10, 5, 50, false));
        assert_eq!(b.pixels[12], 0x8080_0000);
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
