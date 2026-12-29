//! Kinds of pictures that textures may have, and what the driver gets for
//! them. The tables follow those of OpenGL ES 3.0.

/// What a picture is kept as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    /// With a size, for the driver.
    pub inner: u32,
    /// How a page would name the same.
    pub said: u32,
    /// The format that the driver reads from.
    pub format: u32,
    pub kind: u32,
    /// Old formats that only have brightness or transparency: which channel
    /// is seen in which place.
    pub swizzle: Option<[u32; 4]>,
}

const BYTE: u32 = 0x1400;
const UBYTE: u32 = 0x1401;
const SHORT: u32 = 0x1402;
const USHORT: u32 = 0x1403;
const INT: u32 = 0x1404;
const UINT: u32 = 0x1405;
const FLOAT: u32 = 0x1406;
const HALF: u32 = 0x140B;
/// The number that the extension of WebGL 1 has for it.
const OLD_HALF: u32 = 0x8D61;
const RED: u32 = 0x1903;
const ALPHA: u32 = 0x1906;
const RGB: u32 = 0x1907;
const RGBA: u32 = 0x1908;
const LUMINANCE: u32 = 0x1909;
const LUMINANCE_ALPHA: u32 = 0x190A;
const RG: u32 = 0x8227;
const RG_INTEGER: u32 = 0x8228;
const RED_INTEGER: u32 = 0x8D94;
const RGB_INTEGER: u32 = 0x8D98;
const RGBA_INTEGER: u32 = 0x8D99;
const DEPTH: u32 = 0x1902;
const DEPTH_STENCIL: u32 = 0x84F9;
const U4444: u32 = 0x8033;
const U5551: u32 = 0x8034;
const U565: u32 = 0x8363;
const U2101010: u32 = 0x8368;
const U111110: u32 = 0x8C3B;
const U5999: u32 = 0x8C3E;
const U248: u32 = 0x84FA;
const F32U248: u32 = 0x8DAD;

/// With a size: the format that belongs to it, and the kinds of numbers.
const SIZED: &[(u32, u32, &[u32])] = &[
    (0x8229, RED, &[UBYTE]),                   // R8
    (0x8F94, RED, &[BYTE]),                    // R8_SNORM
    (0x822D, RED, &[HALF, FLOAT]),             // R16F
    (0x822E, RED, &[FLOAT]),                   // R32F
    (0x8232, RED_INTEGER, &[UBYTE]),           // R8UI
    (0x8231, RED_INTEGER, &[BYTE]),            // R8I
    (0x8234, RED_INTEGER, &[USHORT]),          // R16UI
    (0x8233, RED_INTEGER, &[SHORT]),           // R16I
    (0x8236, RED_INTEGER, &[UINT]),            // R32UI
    (0x8235, RED_INTEGER, &[INT]),             // R32I
    (0x822B, RG, &[UBYTE]),                    // RG8
    (0x8F95, RG, &[BYTE]),                     // RG8_SNORM
    (0x822F, RG, &[HALF, FLOAT]),              // RG16F
    (0x8230, RG, &[FLOAT]),                    // RG32F
    (0x8238, RG_INTEGER, &[UBYTE]),            // RG8UI
    (0x8237, RG_INTEGER, &[BYTE]),             // RG8I
    (0x823A, RG_INTEGER, &[USHORT]),           // RG16UI
    (0x8239, RG_INTEGER, &[SHORT]),            // RG16I
    (0x823C, RG_INTEGER, &[UINT]),             // RG32UI
    (0x823B, RG_INTEGER, &[INT]),              // RG32I
    (0x8051, RGB, &[UBYTE]),                   // RGB8
    (0x8C41, RGB, &[UBYTE]),                   // SRGB8
    (0x8D62, RGB, &[UBYTE, U565]),             // RGB565
    (0x8F96, RGB, &[BYTE]),                    // RGB8_SNORM
    (0x8C3A, RGB, &[U111110, HALF, FLOAT]),    // R11F_G11F_B10F
    (0x8C3D, RGB, &[U5999, HALF, FLOAT]),      // RGB9_E5
    (0x881B, RGB, &[HALF, FLOAT]),             // RGB16F
    (0x8815, RGB, &[FLOAT]),                   // RGB32F
    (0x8D7D, RGB_INTEGER, &[UBYTE]),           // RGB8UI
    (0x8D8F, RGB_INTEGER, &[BYTE]),            // RGB8I
    (0x8D77, RGB_INTEGER, &[USHORT]),          // RGB16UI
    (0x8D89, RGB_INTEGER, &[SHORT]),           // RGB16I
    (0x8D71, RGB_INTEGER, &[UINT]),            // RGB32UI
    (0x8D83, RGB_INTEGER, &[INT]),             // RGB32I
    (0x8058, RGBA, &[UBYTE]),                  // RGBA8
    (0x8C43, RGBA, &[UBYTE]),                  // SRGB8_ALPHA8
    (0x8F97, RGBA, &[BYTE]),                   // RGBA8_SNORM
    (0x8057, RGBA, &[UBYTE, U5551, U2101010]), // RGB5_A1
    (0x8056, RGBA, &[UBYTE, U4444]),           // RGBA4
    (0x8059, RGBA, &[U2101010]),               // RGB10_A2
    (0x881A, RGBA, &[HALF, FLOAT]),            // RGBA16F
    (0x8814, RGBA, &[FLOAT]),                  // RGBA32F
    (0x8D7C, RGBA_INTEGER, &[UBYTE]),          // RGBA8UI
    (0x8D8E, RGBA_INTEGER, &[BYTE]),           // RGBA8I
    (0x906F, RGBA_INTEGER, &[U2101010]),       // RGB10_A2UI
    (0x8D76, RGBA_INTEGER, &[USHORT]),         // RGBA16UI
    (0x8D88, RGBA_INTEGER, &[SHORT]),          // RGBA16I
    (0x8D70, RGBA_INTEGER, &[UINT]),           // RGBA32UI
    (0x8D82, RGBA_INTEGER, &[INT]),            // RGBA32I
    (0x81A5, DEPTH, &[USHORT, UINT]),          // DEPTH_COMPONENT16
    (0x81A6, DEPTH, &[UINT]),                  // DEPTH_COMPONENT24
    (0x8CAC, DEPTH, &[FLOAT]),                 // DEPTH_COMPONENT32F
    (0x88F0, DEPTH_STENCIL, &[U248]),          // DEPTH24_STENCIL8
    (0x8CAD, DEPTH_STENCIL, &[F32U248]),       // DEPTH32F_STENCIL8
];

/// What the extensions that a page has switched on allow.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extra {
    pub float: bool,
    pub half: bool,
    pub depth: bool,
    pub srgb: bool,
    /// Pictures with such numbers may be drawn into.
    pub draws_float: bool,
    pub draws_half: bool,
    /// Other formats, see [`block`].
    pub s3tc: bool,
    pub s3tc_srgb: bool,
    pub rgtc: bool,
    pub bptc: bool,
}

/// What is wrong with a wish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    Enum,
    Value,
    Operation,
}

pub fn half(kind: u32) -> u32 {
    if kind == OLD_HALF { HALF } else { kind }
}

fn unsized_of(format: u32, kind: u32, second: bool, x: &Extra) -> Result<Kept, No> {
    const ZERO: u32 = 0;
    const ONE: u32 = 1;
    let is_float = kind == FLOAT;
    let is_half = half(kind) == HALF;
    if !second && (kind == HALF || is_float && !x.float || is_half && !x.half) {
        return Err(No::Enum);
    }
    let size = |a: u32, b: u32, c: u32| match () {
        () if kind == UBYTE => Ok(a),
        () if is_half => Ok(b),
        () if is_float => Ok(c),
        () => Err(No::Operation),
    };
    let old =
        |inner, format_now, s| Kept { inner, said: format, format: format_now, kind: half(kind), swizzle: Some(s) };
    let made = |inner| Kept { inner, said: format, format, kind: half(kind), swizzle: None };
    let known = [UBYTE, U4444, U5551, U565, FLOAT, HALF, OLD_HALF, USHORT, UINT, U248];
    if !known.contains(&kind) {
        return Err(No::Enum);
    }
    Ok(match format {
        ALPHA => old(size(0x8229, 0x822D, 0x822E)?, RED, [ZERO, ZERO, ZERO, RED]),
        LUMINANCE => old(size(0x8229, 0x822D, 0x822E)?, RED, [RED, RED, RED, ONE]),
        LUMINANCE_ALPHA => old(size(0x822B, 0x822F, 0x8230)?, RG, [RED, RED, RED, 0x1904]),
        RGB if kind == U565 => made(0x8D62),
        RGB => made(size(0x8051, 0x881B, 0x8815)?),
        RGBA if kind == U4444 => made(0x8056),
        RGBA if kind == U5551 => made(0x8057),
        RGBA => made(size(0x8058, 0x881A, 0x8814)?),
        DEPTH if !second && x.depth => match kind {
            USHORT => made(0x81A5),
            UINT => made(0x81A6),
            _ => return Err(No::Operation),
        },
        DEPTH_STENCIL if !second && x.depth => {
            if kind != U248 {
                return Err(No::Operation);
            }
            made(0x88F0)
        }
        0x8C40 if !second && x.srgb && kind == UBYTE => Kept { format: RGB, ..made(0x8C41) },
        0x8C42 if !second && x.srgb && kind == UBYTE => Kept { format: RGBA, ..made(0x8C43) },
        _ => return Err(if second { No::Operation } else { No::Enum }),
    })
}

/// What `texImage2D` makes of its three numbers.
pub fn kept(inner: u32, format: u32, kind: u32, second: bool, x: &Extra) -> Result<Kept, No> {
    if let Some((_, f, kinds)) = SIZED.iter().find(|s| second && s.0 == inner) {
        if *f != format {
            let is_known = SIZED.iter().any(|s| s.1 == format) || [ALPHA, LUMINANCE, LUMINANCE_ALPHA].contains(&format);
            return Err(if is_known { No::Operation } else { No::Enum });
        }
        if !kinds.contains(&kind) {
            let is_known = SIZED.iter().any(|s| s.2.contains(&kind));
            return Err(if is_known { No::Operation } else { No::Enum });
        }
        return Ok(Kept { inner, said: inner, format, kind, swizzle: None });
    }
    if ![ALPHA, LUMINANCE, LUMINANCE_ALPHA, RGB, RGBA, DEPTH, DEPTH_STENCIL, 0x8C40, 0x8C42].contains(&inner) {
        return Err(if second { No::Value } else { No::Enum });
    }
    if inner != format {
        return Err(No::Operation);
    }
    unsized_of(format, kind, second, x)
}

/// The same for `texStorage2D`, which only knows formats with a size.
pub fn stored(inner: u32) -> Option<Kept> {
    let (_, format, kinds) = SIZED.iter().find(|s| s.0 == inner)?;
    Some(Kept { inner, said: inner, format: *format, kind: kinds[0], swizzle: None })
}

/// Whether bytes of such a format may become a part of a picture.
pub fn takes(k: &Kept, format: u32, kind: u32) -> bool {
    if k.swizzle.is_some() || k.said == k.format || [0x8C40, 0x8C42].contains(&k.said) {
        return k.said == format && k.kind == half(kind);
    }
    SIZED.iter().any(|s| s.0 == k.inner && s.1 == format && s.2.contains(&kind))
}

/// Channels of a format.
pub fn channels(format: u32) -> Option<usize> {
    Some(match format {
        RED | RED_INTEGER | ALPHA | LUMINANCE | DEPTH => 1,
        RG | RG_INTEGER | LUMINANCE_ALPHA | DEPTH_STENCIL => 2,
        RGB | RGB_INTEGER | 0x8C40 => 3,
        RGBA | RGBA_INTEGER | 0x8C42 | 0x80E1 => 4,
        _ => return None,
    })
}

/// Bytes of one pixel, and of one of its numbers.
pub fn pixel(format: u32, kind: u32) -> Option<(usize, usize)> {
    let n = channels(format)?;
    Some(match kind {
        BYTE | UBYTE => (n, 1),
        SHORT | USHORT | HALF | OLD_HALF => (2 * n, 2),
        INT | UINT | FLOAT => (4 * n, 4),
        U4444 | U5551 | U565 => (2, 2),
        U2101010 | U111110 | U5999 | U248 => (4, 4),
        F32U248 => (8, 4),
        _ => return None,
    })
}

fn is_whole(format: u32) -> bool {
    [RED_INTEGER, RG_INTEGER, RGB_INTEGER, RGBA_INTEGER].contains(&format)
}

/// What sort of numbers a picture has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Usual,
    Float,
    Int,
    Uint,
}

pub fn sort(inner: u32) -> Sort {
    let Some((_, f, kinds)) = SIZED.iter().find(|s| s.0 == inner) else { return Sort::Usual };
    if is_whole(*f) {
        return if [BYTE, SHORT, INT].contains(&kinds[0]) { Sort::Int } else { Sort::Uint };
    }
    if *f != DEPTH && kinds.contains(&FLOAT) { Sort::Float } else { Sort::Usual }
}

/// Whether one can draw into it as a colour.
pub fn is_color(k: &Kept, second: bool, x: &Extra) -> bool {
    if k.swizzle.is_some() || [DEPTH, DEPTH_STENCIL].contains(&k.format) {
        return false;
    }
    match k.inner {
        // Those with a sign, with a common exponent, and most with three.
        0x8F94..=0x8F97 | 0x8C3D | 0x8C41 => false,
        0x8D7D | 0x8D8F | 0x8D77 | 0x8D89 | 0x8D71 | 0x8D83 | 0x8815 => false,
        0x881B => !second && x.draws_half,
        0x822D | 0x822F | 0x881A => x.draws_float && second || x.draws_half,
        0x822E | 0x8230 | 0x8814 | 0x8C3A => x.draws_float,
        _ => true,
    }
}

pub fn has_depth(inner: u32) -> bool {
    matches!(inner, 0x81A5 | 0x81A6 | 0x8CAC | 0x88F0 | 0x8CAD)
}

pub fn has_stencil(inner: u32) -> bool {
    matches!(inner, 0x88F0 | 0x8CAD | 0x8D48)
}

/// What `renderbufferStorage` makes of a format.
pub fn drawable(format: u32, second: bool, x: &Extra) -> Option<Kept> {
    let inner = match format {
        DEPTH_STENCIL if !second => 0x88F0,
        0x8D48 => return Some(Kept { inner: format, said: format, format: 0x1901, kind: UBYTE, swizzle: None }),
        0x8056 | 0x8057 | 0x8D62 | 0x81A5 => format,
        0x8C43 if x.srgb => format,
        0x881A | 0x881B if x.draws_half => format,
        0x8814 if x.draws_float => format,
        _ if !second => return None,
        _ => format,
    };
    let k = Kept { said: format, ..stored(inner)? };
    (has_depth(inner) || is_color(&k, second, x)).then_some(k)
}

/// Formats that are made of blocks of 4 × 4: bytes of one block.
pub fn block(format: u32, x: &Extra) -> Option<usize> {
    match format {
        0x83F0 | 0x83F1 if x.s3tc => Some(8),
        0x83F2 | 0x83F3 if x.s3tc => Some(16),
        0x8C4C | 0x8C4D if x.s3tc_srgb => Some(8),
        0x8C4E | 0x8C4F if x.s3tc_srgb => Some(16),
        0x8DBB | 0x8DBC if x.rgtc => Some(8),
        0x8DBD | 0x8DBE if x.rgtc => Some(16),
        0x8E8C..=0x8E8F if x.bptc => Some(16),
        _ => None,
    }
}

/// How the bytes of a page lie one behind the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Store {
    pub align: usize,
    pub row: usize,
    pub image: usize,
    pub skip_pixels: usize,
    pub skip_rows: usize,
    pub skip_images: usize,
}

impl Default for Store {
    fn default() -> Store {
        Store { align: 4, row: 0, image: 0, skip_pixels: 0, skip_rows: 0, skip_images: 0 }
    }
}

impl Store {
    pub const TIGHT: Store = Store { align: 1, row: 0, image: 0, skip_pixels: 0, skip_rows: 0, skip_images: 0 };

    /// Bytes from one row to the next, and where the first pixel is.
    pub fn rows(&self, w: usize, h: usize, pixel: usize) -> Option<(usize, usize, usize)> {
        let row = if self.row > 0 { self.row } else { w };
        let line = row.checked_mul(pixel)?.checked_next_multiple_of(self.align.max(1))?;
        let image = line.checked_mul(if self.image > 0 { self.image } else { h })?;
        let start = image
            .checked_mul(self.skip_images)?
            .checked_add(line.checked_mul(self.skip_rows)?)?
            .checked_add(self.skip_pixels.checked_mul(pixel)?)?;
        Some((line, image, start))
    }

    /// How many bytes there have to be.
    pub fn needed(&self, [w, h, d]: [usize; 3], pixel: usize) -> Option<usize> {
        if w == 0 || h == 0 || d == 0 {
            return Some(0);
        }
        let (line, image, start) = self.rows(w, h, pixel)?;
        start
            .checked_add(image.checked_mul(d - 1)?)?
            .checked_add(line.checked_mul(h - 1)?)?
            .checked_add(w.checked_mul(pixel)?)
    }
}

/// Turns pictures around and makes colours as strong as their transparency
/// says, for bytes of a page. The result has no gaps.
pub fn prepared(
    data: &[u8],
    s: &Store,
    [w, h, d]: [usize; 3],
    (format, kind): (u32, u32),
    flip: bool,
    premultiply: bool,
) -> Option<Vec<u8>> {
    let (size, _) = pixel(format, kind)?;
    let (line, image, start) = s.rows(w, h, size)?;
    let mut out = Vec::with_capacity(w * h * d * size);
    for z in 0..d {
        for y in 0..h {
            let y = if flip { h - 1 - y } else { y };
            let at = start + z * image + y * line;
            out.extend_from_slice(data.get(at..at + w * size)?);
        }
    }
    if premultiply && matches!(format, RGBA | LUMINANCE_ALPHA) {
        let n = channels(format)?;
        match half(kind) {
            UBYTE => out.chunks_exact_mut(n).for_each(|p| {
                let a = u32::from(p[n - 1]);
                p[..n - 1].iter_mut().for_each(|c| *c = ((u32::from(*c) * a + 127) / 255) as u8);
            }),
            U4444 => out.as_chunks_mut::<2>().0.iter_mut().for_each(|p| {
                let v = u32::from(u16::from_le_bytes(*p));
                let one = |s: u32| (((v >> s & 15) * (v & 15) + 7) / 15) << s;
                *p = ((one(12) | one(8) | one(4) | v & 15) as u16).to_le_bytes();
            }),
            U5551 => out.as_chunks_mut::<2>().0.iter_mut().filter(|p| p[0] & 1 == 0).for_each(|p| *p = [0; 2]),
            FLOAT => out.chunks_exact_mut(4 * n).for_each(|p| {
                let (all, _) = p.as_chunks_mut::<4>();
                let a = f32::from_le_bytes(all[n - 1]);
                all[..n - 1].iter_mut().for_each(|c| *c = (f32::from_le_bytes(*c) * a).to_le_bytes());
            }),
            _ => {}
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_formats_fit() {
        let x = Extra::default();
        assert_eq!(kept(RGBA, RGBA, UBYTE, false, &x).map(|k| k.inner), Ok(0x8058));
        assert_eq!(kept(0x8058, RGBA, UBYTE, false, &x), Err(No::Enum));
        assert_eq!(kept(0x8058, RGBA, UBYTE, true, &x).map(|k| k.said), Ok(0x8058));
        assert_eq!(kept(0x8058, RGB, UBYTE, true, &x), Err(No::Operation));
        assert_eq!(kept(RGBA, RGBA, FLOAT, false, &x), Err(No::Enum));
        assert_eq!(kept(LUMINANCE, LUMINANCE, UBYTE, true, &x).map(|k| k.format), Ok(RED));
        assert!(!is_color(&stored(0x8814).expect("known"), true, &x));
        assert!(SIZED.iter().all(|s| s.2.iter().all(|k| pixel(s.1, *k).is_some())));
    }

    #[test]
    fn bytes_that_are_needed() {
        let s = Store::default();
        assert_eq!(s.needed([3, 2, 1], 3), Some(12 + 9));
        assert_eq!(Store { skip_rows: 1, row: 5, ..s }.needed([3, 2, 1], 3), Some(16 + 16 + 9));
        assert_eq!(s.needed([0, 7, 1], 4), Some(0));
        assert_eq!(Store { skip_rows: usize::MAX, ..s }.needed([3, 2, 1], 4), None);
        let data: Vec<u8> = (0..16).collect();
        assert_eq!(prepared(&data[..8], &s, [1, 2, 1], (RGBA, UBYTE), true, false), Some(vec![4, 5, 6, 7, 0, 1, 2, 3]));
        assert_eq!(
            prepared(&[200, 100, 50, 51], &s, [1, 1, 1], (RGBA, UBYTE), false, true),
            Some(vec![40, 20, 10, 51])
        );
        assert_eq!(prepared(&data[..7], &s, [1, 2, 1], (RGBA, UBYTE), true, false), None);
    }
}
