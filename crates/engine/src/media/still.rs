//! AVIF: single pictures as in films, in a file made of boxes. Which picture is
//! meant, where its bytes are and what else belongs to it says the `meta` box.

use super::codec::{Picture, VideoDecoder, careful};
use super::mp4::Bits;
use super::{Broken, Codec, Colors, Sample, Track, draw};
use crate::paint::Rect;
use image::RgbaImage;

const MAX_SIDE: u32 = 16_384;
const MAX_ITEMS: usize = 4096;
const MAX_PIXELS: u64 = 64 << 20;

/// Whether these bytes begin such a file.
pub fn is_avif(b: &[u8]) -> bool {
    let end = b.first_chunk().map_or(0, |n| u32::from_be_bytes(*n) as usize).min(b.len()).min(256);
    b.get(4..8) == Some(b"ftyp") && b.get(8..end).is_some_and(|l| l.chunks(4).any(|n| n == b"avif" || n == b"avis"))
}

#[derive(Clone, Default)]
struct Item {
    id: u32,
    kind: [u8; 4],
    /// Whether the places are in the `idat` box, and where they are.
    inside: bool,
    places: Vec<(u64, u64)>,
    /// Numbers of what is said about it.
    about: Vec<usize>,
}

#[derive(Clone, Copy)]
enum About {
    Size(u32, u32),
    Colors(Colors),
    /// Quarters of a turn against the clock.
    Turned(u8),
    /// Upside down, or left for right.
    Mirrored(bool),
    Alpha,
    Other,
}

/// Pictures, how many are in a row, and the size of all together.
type Tiles = (Vec<Picture>, usize, (u32, u32));

struct File<'a> {
    bytes: &'a [u8],
    inner: &'a [u8],
    main: u32,
    items: Vec<Item>,
    about: Vec<About>,
    /// Kind of the link, from where, and to what.
    links: Vec<([u8; 4], u32, Vec<u32>)>,
}

fn number(b: &mut Bits, size: u8) -> Result<u64, Broken> {
    match size {
        0 => Ok(0),
        4 => Ok(b.u32()?.into()),
        8 => b.u64(),
        _ => Err(Broken),
    }
}

/// An item number, longer in later versions of a box.
fn id(b: &mut Bits, long: bool) -> Result<u32, Broken> {
    if long { b.u32() } else { Ok(b.u16()?.into()) }
}

impl<'a> File<'a> {
    fn new(bytes: &'a [u8]) -> Result<File<'a>, Broken> {
        let mut meta = Bits(bytes).find(b"meta").ok_or(Broken)?;
        meta.version()?;
        let mut f = File { bytes, inner: &[], main: 0, items: Vec::new(), about: Vec::new(), links: Vec::new() };
        let mut places = None;
        for (name, mut b) in meta.boxes() {
            match &name {
                b"pitm" => {
                    let (v, _) = b.version()?;
                    f.main = id(&mut b, v > 0)?;
                }
                b"iinf" => {
                    let (v, _) = b.version()?;
                    id(&mut b, v > 0)?;
                    for (_, mut b) in b.boxes().filter(|b| b.0 == *b"infe").take(MAX_ITEMS) {
                        let (v, _) = b.version()?;
                        if v < 2 {
                            return Err(Broken);
                        }
                        let id = id(&mut b, v > 2)?;
                        b.u16()?;
                        let kind = *b.take(4)?.first_chunk().ok_or(Broken)?;
                        f.items.push(Item { id, kind, ..Item::default() });
                    }
                }
                b"iloc" => places = Some(b),
                b"idat" => f.inner = b.0,
                b"iref" => {
                    let (v, _) = b.version()?;
                    for (kind, mut b) in b.boxes().take(MAX_ITEMS) {
                        let from = id(&mut b, v > 0)?;
                        let n = b.u16()?;
                        let to = (0..n).map(|_| id(&mut b, v > 0)).collect::<Result<_, _>>()?;
                        f.links.push((kind, from, to));
                    }
                }
                b"iprp" => f.properties(b)?,
                _ => {}
            }
        }
        f.locate(places.ok_or(Broken)?)?;
        // What is said about an item may come before the item.
        if let Some(b) = Bits(meta.0).find(b"iprp") {
            f.associate(b)?;
        }
        Ok(f)
    }

    fn locate(&mut self, mut b: Bits) -> Result<(), Broken> {
        let (v, _) = b.version()?;
        let (sizes, more) = (b.u8()?, b.u8()?);
        let (offset, length, base, index) = (sizes >> 4, sizes & 15, more >> 4, if v > 0 { more & 15 } else { 0 });
        let n = id(&mut b, v > 1)?;
        for _ in 0..n.min(MAX_ITEMS as u32) {
            let id = id(&mut b, v > 1)?;
            let how = if v > 0 { b.u16()? & 15 } else { 0 };
            b.u16()?;
            let base = number(&mut b, base)?;
            let mut places = Vec::new();
            for _ in 0..b.u16()? {
                number(&mut b, index)?;
                let at = number(&mut b, offset)?;
                places.push((base.checked_add(at).ok_or(Broken)?, number(&mut b, length)?));
            }
            if let Some(i) = self.items.iter_mut().find(|i| i.id == id).filter(|_| how < 2) {
                (i.inside, i.places) = (how == 1, places);
            }
        }
        Ok(())
    }

    fn properties(&mut self, b: Bits) -> Result<(), Broken> {
        for (name, mut b) in b.find(b"ipco").ok_or(Broken)?.boxes().take(MAX_ITEMS) {
            self.about.push(match &name {
                b"ispe" => {
                    b.version()?;
                    About::Size(b.u32()?, b.u32()?)
                }
                b"colr" if b.0.starts_with(b"nclx") => {
                    b.take(6)?;
                    let known = |v: u16| u8::try_from(v).ok().filter(|v| *v != 2);
                    let (transfer, matrix) = (known(b.u16()?), known(b.u16()?));
                    About::Colors(Colors { matrix, transfer, full: b.u8()? & 0x80 != 0 })
                }
                b"irot" => About::Turned(b.u8()? & 3),
                b"imir" => About::Mirrored(b.u8()? & 1 == 0),
                b"auxC" => {
                    b.version()?;
                    let is = |s: &[u8]| b.0.starts_with(s);
                    if is(b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha") || is(b"urn:mpeg:hevc:2015:auxid:1") {
                        About::Alpha
                    } else {
                        About::Other
                    }
                }
                _ => About::Other,
            });
        }
        Ok(())
    }

    fn associate(&mut self, b: Bits) -> Result<(), Broken> {
        for (_, mut b) in b.boxes().filter(|b| b.0 == *b"ipma") {
            let (v, flags) = b.version()?;
            for _ in 0..b.u32()?.min(MAX_ITEMS as u32) {
                let id = id(&mut b, v > 0)?;
                let mut about = Vec::new();
                for _ in 0..b.u8()? {
                    let n = if flags & 1 != 0 { usize::from(b.u16()? & 0x7FFF) } else { usize::from(b.u8()? & 0x7F) };
                    // They are counted from one; zero is nothing.
                    about.extend(n.checked_sub(1));
                }
                if let Some(i) = self.items.iter_mut().find(|i| i.id == id) {
                    i.about = about;
                }
            }
        }
        Ok(())
    }

    fn item(&self, id: u32) -> Result<&Item, Broken> {
        self.items.iter().find(|i| i.id == id).ok_or(Broken)
    }

    fn said<'b>(&'b self, i: &'b Item) -> impl Iterator<Item = About> + 'b {
        i.about.iter().filter_map(|n| self.about.get(*n)).copied()
    }

    fn size(&self, i: &Item) -> Result<(u32, u32), Broken> {
        let found = self.said(i).find_map(|a| if let About::Size(w, h) = a { Some((w, h)) } else { None });
        let (w, h) = found.ok_or(Broken)?;
        let is_good = (1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h);
        if is_good && u64::from(w) * u64::from(h) <= MAX_PIXELS { Ok((w, h)) } else { Err(Broken) }
    }

    fn data(&self, i: &Item) -> Result<Vec<u8>, Broken> {
        let from = if i.inside { self.inner } else { self.bytes };
        let mut out = Vec::new();
        for (at, n) in &i.places {
            let at = usize::try_from(*at).map_err(|_| Broken)?;
            // Without a length it is all that follows.
            let rest = from.get(at..).ok_or(Broken)?;
            let n = if *n == 0 { rest.len() } else { usize::try_from(*n).map_err(|_| Broken)? };
            out.extend(rest.get(..n).ok_or(Broken)?);
            if out.len() > from.len() {
                return Err(Broken);
            }
        }
        Ok(out)
    }

    /// The picture of one item, as the film decoder gives it.
    fn film(&self, i: &Item) -> Result<Picture, Broken> {
        if i.kind != *b"av01" {
            return Err(Broken);
        }
        let colors = self.said(i).find_map(|a| if let About::Colors(c) = a { Some(c) } else { None });
        let size = self.size(i)?;
        let t = Track {
            id: 0,
            codec: Codec::Av1,
            setup: Default::default(),
            size,
            shown: size,
            colors: colors.unwrap_or_default(),
        };
        let data = self.data(i)?.into();
        let s = Sample { track: 0, dts: 0, pts: 0, duration: 0, key: true, data, lock: None };
        VideoDecoder::new(&t)?.decode(&s)?.ok_or(Broken)
    }

    /// The pieces that make an item: itself, or the tiles of a grid with their
    /// number in a row, and its size.
    fn tiles(&self, i: &Item) -> Result<Tiles, Broken> {
        if i.kind != *b"grid" {
            let p = self.film(i)?;
            let size = (p.width as u32, p.height as u32);
            return Ok((vec![p], 1, size));
        }
        let data = self.data(i)?;
        let mut b = Bits(&data);
        b.u8()?;
        let long = b.u8()? & 1 != 0;
        let (rows, columns) = (usize::from(b.u8()?) + 1, usize::from(b.u8()?) + 1);
        let size = (id(&mut b, long)?, id(&mut b, long)?);
        if size.0 == 0
            || size.1 == 0
            || size.0.max(size.1) > MAX_SIDE
            || u64::from(size.0) * u64::from(size.1) > MAX_PIXELS
        {
            return Err(Broken);
        }
        let parts = self.links.iter().find(|l| l.0 == *b"dimg" && l.1 == i.id).ok_or(Broken)?;
        if parts.2.len() != rows * columns || parts.2.len() > 256 {
            return Err(Broken);
        }
        let all = parts.2.iter().map(|id| self.film(self.item(*id)?)).collect::<Result<_, _>>()?;
        Ok((all, columns, size))
    }
}

/// Puts tiles next to each other; `paint` makes the pixels of one.
fn put<T: Copy + Default>(
    (tiles, columns, (w, h)): Tiles,
    paint: impl Fn(&Picture) -> Vec<T>,
) -> Result<Vec<T>, Broken> {
    let (w, h) = (w as usize, h as usize);
    let (tw, th) = tiles.first().map(|t| (t.width, t.height)).ok_or(Broken)?;
    if tiles.iter().any(|t| (t.width, t.height) != (tw, th)) {
        return Err(Broken);
    }
    let mut out = vec![T::default(); w * h];
    for (i, t) in tiles.iter().enumerate() {
        let (x, y) = (i % columns * tw, i / columns * th);
        let pixels = paint(t);
        for (k, row) in pixels.chunks(tw).enumerate().take(h.saturating_sub(y)) {
            let n = tw.min(w.saturating_sub(x));
            if n > 0 {
                out[(y + k) * w + x..][..n].copy_from_slice(&row[..n]);
            }
        }
    }
    Ok(out)
}

fn colored(p: &Picture) -> Vec<u32> {
    if p.colors.matrix == Some(0) && p.shared == (0, 0) {
        // Green, blue and red as they are.
        let part = |i: usize, x: usize, y: usize| u32::from(p.planes[i][y * p.strides[i] + x]);
        let at = |i: usize| (i % p.width, i / p.width);
        return (0..p.width * p.height)
            .map(at)
            .map(|(x, y)| part(2, x, y) << 16 | part(0, x, y) << 8 | part(1, x, y))
            .collect();
    }
    let mut out = vec![0; p.width * p.height];
    let all = Rect::new(0, 0, p.width as i32, p.height as i32);
    draw::draw(p, all, all, (&mut out, p.width), 0);
    out
}

fn covers(p: &Picture) -> Vec<u8> {
    let rows = p.planes[0].chunks(p.strides[0].max(1)).take(p.height).flat_map(|r| r[..p.width].iter());
    let wide = |v: u8| ((i32::from(v) - 16) * 255 / 219).clamp(0, 255) as u8;
    if p.colors.full { rows.copied().collect() } else { rows.map(|v| wide(*v)).collect() }
}

/// Width and height, as it is shown.
pub fn size(b: &[u8]) -> Option<(u32, u32)> {
    let f = File::new(b).ok()?;
    let i = f.item(f.main).ok()?;
    let (w, h) = f.size(i).ok()?;
    let turned = f.said(i).any(|a| matches!(a, About::Turned(n) if n & 1 == 1));
    Some(if turned { (h, w) } else { (w, h) })
}

pub fn decode(b: &[u8]) -> Option<RgbaImage> {
    careful(|| read(b)).ok()
}

fn read(b: &[u8]) -> Result<RgbaImage, Broken> {
    let f = File::new(b)?;
    let i = f.item(f.main)?;
    f.size(i)?;
    let tiles = f.tiles(i)?;
    let size = tiles.2;
    let colors = put(tiles, colored)?;
    let is_alpha = |i: &&Item| f.said(i).any(|a| matches!(a, About::Alpha));
    let mut about = f.links.iter().filter(|l| l.0 == *b"auxl" && l.2.contains(&i.id));
    let alpha = about.find_map(|l| f.item(l.1).ok().filter(is_alpha)).map(|i| f.tiles(i)).transpose()?;
    // One of another size would have to be stretched, which nobody makes.
    let alpha = alpha.filter(|a| a.2 == size).map(|a| put(a, covers)).transpose()?;
    let mut out = Vec::with_capacity(colors.len() * 4);
    for (n, p) in colors.iter().enumerate() {
        out.extend([(p >> 16) as u8, (p >> 8) as u8, *p as u8, alpha.as_ref().map_or(255, |a| a[n])]);
    }
    let mut p = RgbaImage::from_raw(size.0, size.1, out).ok_or(Broken)?;
    for a in f.said(i) {
        use image::imageops as o;
        p = match a {
            About::Turned(1) => o::rotate270(&p),
            About::Turned(2) => o::rotate180(&p),
            About::Turned(3) => o::rotate90(&p),
            About::Mirrored(true) => o::flip_vertical(&p),
            About::Mirrored(false) => o::flip_horizontal(&p),
            _ => continue,
        };
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: &[u8] = include_bytes!("../../tests/media/plain.avif");
    const CLEAR: &[u8] = include_bytes!("../../tests/media/clear.avif");

    #[test]
    fn pictures() {
        for file in [PLAIN, CLEAR] {
            assert!(is_avif(file) && size(file) == Some((120, 90)));
            let p = decode(file).expect("a picture");
            let near = |x: u32, y: u32, want: [u8; 3]| {
                let got = p.get_pixel(x, y).0;
                assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) < 14), "{x},{y}: {got:?} {want:?}");
            };
            near(40, 40, [255, 0, 0]);
            near(100, 70, [200, 100, 50]);
            near(5, 80, [10, 100, 240]);
        }
        let alpha = |f: &[u8], y| decode(f).expect("a picture").get_pixel(60, y).0[3];
        assert!(alpha(PLAIN, 45) == 255 && alpha(CLEAR, 2) < 20 && alpha(CLEAR, 87) > 235);
        assert!(alpha(CLEAR, 45).abs_diff(128) < 12);
    }

    #[test]
    fn damaged_files() {
        for file in [PLAIN, CLEAR] {
            for i in 0..file.len() {
                let mut bad = file.to_vec();
                bad[i] ^= 0x55;
                size(&bad);
                size(&file[..i]);
                // The boxes come first; the picture itself takes longer.
                if i < 420 || i % 37 == 0 {
                    decode(&bad);
                    decode(&file[..i]);
                }
            }
        }
        assert!(!is_avif(b"") && !is_avif(b"\0\0\0\x20ftypmp42isom") && decode(b"\0\0\0\x08meta").is_none());
    }
}
