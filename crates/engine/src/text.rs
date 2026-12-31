//! Fonts: discovery, fallback, shaping and glyph rasterization.
//!
//! Font files are memory mapped, so the pages are shared with every other
//! program using them. Shaped words and glyph bitmaps are cached once per
//! process and used by all tabs.

use crate::canvas::{Shape, op};
use crate::css::sheet::{Base, Palette};
use crate::css::words::Word;
use crate::fast::HashMap;
use crate::formula::Sizes;
use crate::style::ComputedStyle;
use fontdb::{Database, FaceInfo, Family, Language, Query, Stretch, Style as FaceStyle, Weight};
use resvg::tiny_skia::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockWriteGuard, Weak};
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::shape::{Direction, ShapeContext};
use swash::text::Codepoint;
use swash::zeno::{Angle, Format, Transform, Vector};
use swash::{CacheKey, FontRef, Usability};
use ttf_parser::math::Table;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub underline_offset: f32,
    pub underline_size: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub id: u16,
    pub font: u16,
    pub x: f32,
    pub y: f32,
}

/// A shaped piece of text without line break opportunities.
#[derive(Debug, PartialEq)]
pub struct Shaped {
    /// For searching and copying.
    pub text: Arc<str>,
    pub glyphs: Box<[Glyph]>,
    pub width: f32,
    pub size: f32,
    /// Above and below the baseline, if letters of other fonts want more room
    /// than those of the first one.
    pub tall: Option<(f32, f32)>,
}

fn empty(size: f32) -> Shaped {
    Shaped { text: "".into(), glyphs: Box::default(), width: 0.0, size, tall: None }
}

/// What layout needs from fonts; tests use a fake with fixed metrics.
/// Shapes one text after the other in the same style.
pub type Shaper<'a> = dyn FnMut(&str) -> Arc<Shaped> + 'a;

pub trait TextBackend {
    fn shape(&self, text: &str, style: &ComputedStyle) -> Arc<Shaped>;

    /// Runs `work`, which must not use the backend in any other way.
    fn shape_many(&self, style: &ComputedStyle, work: &mut dyn FnMut(&mut Shaper)) {
        work(&mut |t| self.shape(t, style));
    }

    /// Which fonts there are. Shaped texts can be used again while it stays.
    fn fonts(&self) -> u64 {
        0
    }

    fn metrics(&self, style: &ComputedStyle) -> Metrics;

    /// The distances in formulas.
    fn formula(&self, style: &ComputedStyle) -> Sizes {
        Sizes::plain(&self.metrics(style), style.font_size)
    }

    /// How far the letters themselves reach above and below the baseline.
    fn ink(&self, s: &Shaped) -> (f32, f32) {
        (s.size * 0.8, s.size * 0.2)
    }

    /// A sign that is at least `size` high, or wide, if there is a larger form.
    /// Its `y` begins at the baseline.
    fn grown(&self, _c: char, _style: &ComputedStyle, _size: f32, _upright: bool) -> Option<Arc<Shaped>> {
        None
    }

    /// How much it leans over at the top right.
    fn lean(&self, _s: &Shaped) -> f32 {
        0.0
    }

    /// The shape of a letter, its origin at zero.
    fn outline(&self, _font: u16, _glyph: u16, _size: f32) -> Option<Path> {
        None
    }
}

/// Marks belong to the character in front of them.
pub fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36F | 0x200D | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF)
}

/// Scripts written without spaces break between any two characters.
pub fn is_ideographic(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFF60 | 0x20000..=0x3FFFF)
}

/// For whom there is nothing to read.
pub struct NoText;

impl TextBackend for NoText {
    fn shape(&self, text: &str, style: &ComputedStyle) -> Arc<Shaped> {
        Arc::new(Shaped { text: text.into(), glyphs: Box::default(), width: 0.0, size: style.font_size, tall: None })
    }
    fn metrics(&self, _: &ComputedStyle) -> Metrics {
        Metrics {
            ascent: 0.0,
            descent: 0.0,
            line_gap: 0.0,
            x_height: 0.0,
            cap_height: 0.0,
            underline_offset: 0.0,
            underline_size: 0.0,
        }
    }
}

#[derive(Debug)]
pub struct GlyphImage {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    /// One coverage byte per pixel, or RGBA when `color` is set.
    pub data: Vec<u8>,
    pub color: bool,
}

struct Face {
    data: Arc<dyn AsRef<[u8]> + Send + Sync>,
    offset: u32,
    key: CacheKey,
    embolden: bool,
    oblique: bool,
    /// Less than one for small capitals that the font does not have.
    scale: f32,
    /// The settings of variable fonts.
    axes: Vec<(u32, f32)>,
    /// See [`crate::colored`].
    pictures: bool,
}

/// Names of axes of variable fonts, and the bits of their values.
pub type Axes = Arc<[(u32, u32)]>;

const WEIGHT: u32 = swash::tag_from_bytes(b"wght");
const WIDTH: u32 = swash::tag_from_bytes(b"wdth");
const SIZE: u32 = swash::tag_from_bytes(b"opsz");

impl Face {
    fn font(&self) -> FontRef<'_> {
        FontRef { data: (*self.data).as_ref(), offset: self.offset, key: self.key }
    }
    fn variations(&self) -> impl Iterator<Item = (u32, f32)> + '_ {
        self.axes.iter().copied()
    }
    fn is_colored(&self) -> bool {
        let font = self.font();
        [b"COLR", b"CBDT", b"sbix"].iter().any(|t| font.table(swash::tag_from_bytes(t)).is_some())
    }
}

/// A font file downloaded by a page, unpacked.
pub struct FontData {
    id: u64,
    bytes: Vec<u8>,
}

impl AsRef<[u8]> for FontData {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl FontData {
    /// Accepts WOFF2, WOFF, TrueType and OpenType.
    pub fn new(bytes: Vec<u8>) -> Option<FontData> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        // The decoder gets hostile files; a panic in it must stay in here.
        let unpack = || match bytes.get(..4)? {
            b"wOF2" => wuff::decompress_woff2(&bytes).ok(),
            b"wOFF" => wuff::decompress_woff1(&bytes).ok(),
            _ => Some(bytes.clone()),
        };
        let mut bytes = std::panic::catch_unwind(std::panic::AssertUnwindSafe(unpack)).ok()??;
        FontRef::from_index(&bytes, 0)?;
        bytes.shrink_to_fit();
        Some(FontData { id: NEXT.fetch_add(1, Ordering::Relaxed), bytes })
    }

    pub fn memory(&self) -> usize {
        self.bytes.len()
    }
}

pub struct WebFont {
    pub family: Arc<str>,
    pub cut: Cut,
    pub data: Arc<FontData>,
}

/// A font whose first palette is another one of its own, with some changes.
fn painted(font: &[u8], (base, changes): &Colors) -> Option<Vec<u8>> {
    let two = |at: usize| Some(usize::from(u16::from_be_bytes(font.get(at..at + 2)?.try_into().ok()?)));
    let four = |at: usize| Some(u32::from_be_bytes(font.get(at..at + 4)?.try_into().ok()?) as usize);
    // For files with several fonts, of which only the first one is used.
    let start = if font.starts_with(b"ttcf") { four(12)? } else { 0 };
    let find = |i: usize| Some(start + 12 + i * 16).filter(|at| font.get(*at..at + 4) == Some(b"CPAL"));
    let table = four((0..two(start + 4)?).find_map(find)? + 8)?;
    let (entries, palettes, records) = (two(table + 2)?, two(table + 4)?, table.checked_add(four(table + 8)?)?);
    if usize::from(*base) >= palettes {
        return None;
    }
    let from = two(table + 12 + usize::from(*base) * 2)?;
    let mut out = font.to_vec();
    out[table + 12..table + 14].copy_from_slice(&(from as u16).to_be_bytes());
    for (i, c) in changes.iter().filter(|c| usize::from(c.0) < entries) {
        let at = records + (from + usize::from(*i)) * 4;
        // Blue comes first, and the alpha value last.
        out.get_mut(at..at + 4)?.copy_from_slice(&c.to_le_bytes());
    }
    Some(out)
}

/// What a face is made for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub weight: (u16, u16),
    /// In percent of the ordinary width.
    pub width: (f32, f32),
    pub italic: bool,
}

/// The downloaded fonts of a page. Families in here hide installed ones.
pub struct FontSet {
    id: u64,
    fonts: Vec<WebFont>,
    palettes: Vec<Palette>,
}

impl std::fmt::Debug for FontSet {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "FontSet({} fonts)", self.fonts.len())
    }
}

impl Cut {
    pub const PLAIN: Cut = Cut { weight: (400, 400), width: (100.0, 100.0), italic: false };

    /// How badly the face fits a text; 0 is perfect. The width comes first.
    pub fn distance(&self, (weight, width, italic): (u16, f32, bool)) -> u32 {
        let (lo, hi) = self.width;
        // Narrow texts rather take a narrower face, wide ones a wider one.
        let (below, above) = ((width - hi).max(0.0), (lo - width).max(0.0));
        let other = if width <= 100.0 { above } else { below };
        let d = below + above + if other > 0.0 { 500.0 } else { 0.0 };
        (d * 10.0) as u32 * 100_000 + face_distance(self.weight, self.italic, weight, italic)
    }
}

/// The same without the width. Follows the CSS font matching order.
fn face_distance(weight: (u16, u16), italic: bool, want: u16, want_italic: bool) -> u32 {
    let (lo, hi) = weight;
    let w = if (lo..=hi).contains(&want) {
        0
    } else if want > hi {
        let d = u32::from(want - hi);
        // Below the wanted weight: first choice for light text only.
        if want > 500 { 1000 + d } else { 500 + d }
    } else {
        let d = u32::from(lo - want);
        if (400..=500).contains(&want) && lo <= 500 || want > 500 { d } else { 1000 + d }
    };
    w + if italic == want_italic { 0 } else { 10_000 }
}

impl FontSet {
    pub fn new(fonts: Vec<WebFont>, palettes: Vec<Palette>) -> Arc<FontSet> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(FontSet { id: NEXT.fetch_add(1, Ordering::Relaxed), fonts, palettes })
    }

    /// The colours that a font shall have, if not its usual ones.
    fn colors(&self, f: &WebFont, s: &ComputedStyle) -> Option<Colors> {
        let name = s.words.own_text(Word::Palette)?;
        let font = FontRef::from_index(&f.data.bytes, 0)?;
        let all = || font.color_palettes();
        let find = |dark: bool| {
            let fits = |u: Usability| u == Usability::Both || (u == Usability::Dark) == dark;
            all().find(|p| p.usability().is_some_and(fits)).map_or(0, |p| p.index())
        };
        let (base, changes) = match &**name {
            "light" => (find(false), Vec::new()),
            "dark" => (find(true), Vec::new()),
            name => {
                let is_it = |p: &&Palette| *p.name == *name && p.families.iter().any(|n| **n == *f.family);
                let p = self.palettes.iter().rfind(is_it)?;
                let base = match p.base {
                    Base::Light => find(false),
                    Base::Dark => find(true),
                    // One that is not there means the first one.
                    Base::Number(n) => {
                        if usize::from(n) < all().count() {
                            n
                        } else {
                            0
                        }
                    }
                };
                (base, p.changes.iter().map(|(i, c)| (*i, c.0)).collect())
            }
        };
        (all().count() > 0 && (base > 0 || !changes.is_empty())).then_some((base, changes))
    }

    /// All files of the best matching face; large fonts come in several parts.
    fn matching(&self, family: &str, s: &ComputedStyle) -> Vec<&WebFont> {
        let of = || self.fonts.iter().filter(|f| &*f.family == family);
        let distance = |f: &&WebFont| f.cut.distance((s.font_weight, s.font_width, s.italic));
        let Some(best) = of().map(|f| distance(&f)).min() else { return Vec::new() };
        of().filter(|f| distance(f) == best).collect()
    }
}

/// The text backend of one page: installed fonts plus its own.
pub struct PageFonts<'a> {
    pub context: &'a FontContext,
    pub set: Option<&'a Arc<FontSet>>,
}

impl TextBackend for PageFonts<'_> {
    fn shape(&self, text: &str, style: &ComputedStyle) -> Arc<Shaped> {
        self.context.lock().shape_cached(text, style, self.set)
    }
    fn shape_many(&self, style: &ComputedStyle, work: &mut dyn FnMut(&mut Shaper)) {
        let mut i = self.context.lock();
        let spec = i.spec(style, self.set);
        work(&mut |t| i.shape_as(t, spec, style));
    }
    fn fonts(&self) -> u64 {
        self.set.map_or(0, |s| s.id)
    }
    fn outline(&self, font: u16, glyph: u16, size: f32) -> Option<Path> {
        self.context.outline(font, glyph, size, false)?.finish()
    }
    fn metrics(&self, style: &ComputedStyle) -> Metrics {
        let mut i = self.context.lock();
        let spec = i.spec(style, self.set);
        i.spec_list[spec as usize].metrics
    }
    fn formula(&self, style: &ComputedStyle) -> Sizes {
        self.context.lock().formula(style, self.set)
    }
    fn ink(&self, s: &Shaped) -> (f32, f32) {
        self.context.lock().ink(s)
    }
    fn grown(&self, c: char, style: &ComputedStyle, size: f32, upright: bool) -> Option<Arc<Shaped>> {
        self.context.lock().grown(c, style, self.set, size, upright)
    }
    fn lean(&self, s: &Shaped) -> f32 {
        self.context.lock().lean(s)
    }
}

/// A font request: everything that influences shaping.
#[derive(Clone, PartialEq, Eq, Hash)]
struct SpecKey {
    /// The page's fonts; 0 without any.
    set: u64,
    families: Arc<str>,
    size: u32,
    weight: u16,
    width: u32,
    axes: Axes,
    italic: bool,
    spacing: u32,
    /// See `Words::of_fonts`.
    words: Arc<str>,
}

struct Spec {
    faces: Arc<[u16]>,
    metrics: Metrics,
    features: Arc<[Feature]>,
    /// Which letters become small capitals made from the large ones.
    small: Small,
}

type Feature = swash::Setting<u16>;

#[derive(Clone, Copy, PartialEq)]
enum Small {
    None,
    Lower,
    All,
}

/// What the style asks of the font, apart from the letters themselves.
fn features(s: &ComputedStyle) -> Vec<Feature> {
    // Icons often only have this one.
    let mut out: Vec<Feature> = vec![("rlig", 1u16).into()];
    if s.letter_spacing != 0.0 {
        out.extend([("liga", 0), ("clig", 0)].map(Feature::from));
    }
    if s.words.is_usual() {
        return out;
    }
    let mut add = |all: &[(&str, u16)]| out.extend(all.iter().map(|f| Feature::from(*f)));
    if s.words.get(Word::Kerning) == "none" {
        add(&[("kern", 0)]);
    }
    for w in [Word::Ligatures, Word::Numeric, Word::EastAsian, Word::Raised, Word::Alternates, Word::Caps] {
        for k in s.words.get(w).split(' ') {
            add(match (w, k) {
                (Word::Ligatures, "none") => &[("liga", 0), ("clig", 0), ("dlig", 0), ("hlig", 0), ("calt", 0)],
                (_, "common-ligatures") => &[("liga", 1), ("clig", 1)],
                (_, "no-common-ligatures") => &[("liga", 0), ("clig", 0)],
                (_, "discretionary-ligatures") => &[("dlig", 1)],
                (_, "no-discretionary-ligatures") => &[("dlig", 0)],
                (_, "historical-ligatures") => &[("hlig", 1)],
                (_, "no-historical-ligatures") => &[("hlig", 0)],
                (_, "contextual") => &[("calt", 1)],
                (_, "no-contextual") => &[("calt", 0)],
                (_, "lining-nums") => &[("lnum", 1)],
                (_, "oldstyle-nums") => &[("onum", 1)],
                (_, "proportional-nums") => &[("pnum", 1)],
                (_, "tabular-nums") => &[("tnum", 1)],
                (_, "diagonal-fractions") => &[("frac", 1)],
                (_, "stacked-fractions") => &[("afrc", 1)],
                (_, "ordinal") => &[("ordn", 1)],
                (_, "slashed-zero") => &[("zero", 1)],
                (_, "jis78") => &[("jp78", 1)],
                (_, "jis83") => &[("jp83", 1)],
                (_, "jis90") => &[("jp90", 1)],
                (_, "jis04") => &[("jp04", 1)],
                (_, "simplified") => &[("smpl", 1)],
                (_, "traditional") => &[("trad", 1)],
                (_, "full-width") => &[("fwid", 1)],
                (_, "proportional-width") => &[("pwid", 1)],
                (_, "ruby") => &[("ruby", 1)],
                (_, "sub") => &[("subs", 1)],
                (_, "super") => &[("sups", 1)],
                (_, "historical-forms") => &[("hist", 1)],
                (_, "small-caps") => &[("smcp", 1)],
                (_, "all-small-caps") => &[("smcp", 1), ("c2sc", 1)],
                (_, "petite-caps") => &[("pcap", 1)],
                (_, "all-petite-caps") => &[("pcap", 1), ("c2pc", 1)],
                (_, "unicase") => &[("unic", 1)],
                (_, "titling-caps") => &[("titl", 1)],
                _ => &[],
            });
        }
    }
    // What is said in the language of fonts has the last word.
    for f in s.words.get(Word::Features).split(", ").filter(|f| *f != "normal") {
        let (tag, value) = f.rsplit_once("\" ").unwrap_or((f.trim_end_matches('"'), "1"));
        out.push((tag.trim_start_matches('"'), value.parse().unwrap_or(1)).into());
    }
    out
}

type FaceKey = (fontdb::ID, bool, bool, u16);
type WebKey = (u64, bool, bool, u16, u8, u32, Axes, Option<Colors>);
/// Which set of colours of a font, and what is different in it.
type Colors = (u16, Vec<(u16, u32)>);
type GlyphKey = (u16, u16, u32, u8);

struct Inner {
    db: Database,
    /// Lower-case family name to the exact one.
    names: HashMap<String, String>,
    faces: Vec<Face>,
    face_index: HashMap<FaceKey, u16>,
    /// Font for characters the requested families lack.
    fallback: HashMap<(char, bool, bool, bool), Option<u16>>,
    /// Faces of downloaded fonts: `(data, bold, oblique, weight)`.
    web_index: HashMap<WebKey, u16>,
    free_faces: Vec<u16>,
    /// Faces for small capitals, by the usual ones.
    small: HashMap<u16, u16>,
    /// The same fonts in other sizes, see [`Inner::adjusted`].
    sized: HashMap<(u16, u32), u16>,
    sets: Vec<Weak<FontSet>>,
    specs: HashMap<SpecKey, u32>,
    /// Those asked for last, as texts next to each other mostly look alike.
    recent: [Option<(SpecKey, u32)>; 4],
    spec_list: Vec<Spec>,
    words: HashMap<u32, HashMap<Arc<str>, Arc<Shaped>>>,
    word_count: usize,
    /// How far glyphs reach above and below the baseline, by font and size.
    inks: HashMap<(u16, u16, u32), Option<(f32, f32)>>,
    glyphs: Arc<RwLock<Glyphs>>,
    shape: ShapeContext,
    scale: ScaleContext,
}

fn write(g: &RwLock<Glyphs>) -> RwLockWriteGuard<'_, Glyphs> {
    g.write().unwrap_or_else(PoisonError::into_inner)
}

const MAX_WORDS: usize = 30_000;
const MAX_GLYPH_BYTES: usize = 8 << 20;

/// Letters as pictures. These have a lock of their own: several threads that
/// draw want them, and must not wait for one that breaks lines meanwhile.
#[derive(Default)]
struct Glyphs {
    all: HashMap<GlyphKey, Option<Arc<GlyphImage>>>,
    bytes: usize,
}

/// Who needs both locks takes the one of `inner` first.
pub struct FontContext {
    inner: Mutex<Inner>,
    glyphs: Arc<RwLock<Glyphs>>,
}

impl Default for FontContext {
    fn default() -> Self {
        Self::new()
    }
}

/// Installed substitutes for well-known families, best match first.
fn aliases(family: &str) -> &'static [&'static str] {
    match family {
        "serif" | "times" | "times new roman" | "ui-serif" => &[
            "times new roman",
            "times",
            "liberation serif",
            "tinos",
            "nimbus roman",
            "noto serif",
            "dejavu serif",
            "freeserif",
        ],
        "sans-serif" | "arial" | "helvetica" | "helvetica neue" | "-webkit-body" => {
            if cfg!(target_os = "macos") {
                &["helvetica", "helvetica neue", "arial"]
            } else {
                &["arial", "liberation sans", "arimo", "nimbus sans", "noto sans", "dejavu sans", "freesans"]
            }
        }
        "monospace" | "ui-monospace" => {
            if cfg!(target_os = "windows") {
                &["consolas", "courier new"]
            } else if cfg!(target_os = "macos") {
                &["menlo", "courier"]
            } else {
                &["dejavu sans mono", "liberation mono", "noto sans mono", "cousine", "freemono"]
            }
        }
        "courier new" | "courier" => &["courier new", "liberation mono", "cousine", "courier", "freemono"],
        "system-ui" | "-apple-system" | "blinkmacsystemfont" | "ui-sans-serif" => {
            if cfg!(target_os = "windows") {
                &["segoe ui", "arial"]
            } else if cfg!(target_os = "macos") {
                &["helvetica neue", "helvetica"]
            } else {
                &["cantarell", "ubuntu", "noto sans", "liberation sans", "dejavu sans"]
            }
        }
        "math" => &[
            "cambria math",
            "stix two math",
            "latin modern math",
            "noto sans math",
            "times new roman",
            "liberation serif",
        ],
        "georgia" => &["georgia", "gelasio"],
        "cambria" => &["cambria", "caladea"],
        "calibri" => &["calibri", "carlito"],
        "verdana" => &["verdana", "dejavu sans"],
        "cursive" => &["comic sans ms", "apple chancery", "z003"],
        "fantasy" => &["impact", "papyrus"],
        _ => &[],
    }
}

/// Tried before scanning every installed font for a missing character.
const FALLBACK: &[&str] = &[
    "noto sans",
    "segoe ui",
    "dejavu sans",
    "liberation sans",
    "noto color emoji",
    "segoe ui emoji",
    "apple color emoji",
    "twemoji",
    "noto emoji",
    "segoe ui symbol",
    "apple symbols",
    "noto sans symbols",
    "noto sans symbols2",
    "noto sans cjk jp",
    "noto sans cjk sc",
    "microsoft yahei",
    "pingfang sc",
    "yu gothic",
    "ms gothic",
    "hiragino sans",
    "malgun gothic",
    "apple sd gothic neo",
    "wenquanyi zen hei",
    "ipagothic",
    "noto sans arabic",
    "noto sans hebrew",
    "noto sans devanagari",
    "nirmala ui",
    "leelawadee ui",
    "arial unicode ms",
    "freesans",
    "freeserif",
];

/// Characters that are coloured pictures even if nothing is said about it.
fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF | 0x231A | 0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD | 0x25FE | 0x2614 | 0x2615
        | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA | 0x26AB | 0x26BD | 0x26BE | 0x26C4 | 0x26C5 | 0x26CE
        | 0x26D4 | 0x26EA | 0x26F2 | 0x26F3 | 0x26F5 | 0x26FA | 0x26FD | 0x2705 | 0x270A | 0x270B | 0x2728 | 0x274C
        | 0x274E | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B | 0x2B1C | 0x2B50 | 0x2B55)
}

/// What is known about an installed font without opening its file.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub path: String,
    pub index: u32,
    pub families: Vec<String>,
    pub name: String,
    /// 0 is upright, 1 italic, 2 oblique.
    pub style: u8,
    pub weight: u16,
    /// From 1 (narrowest) to 9.
    pub stretch: u16,
    pub monospaced: bool,
}

const STRETCHES: [Stretch; 9] = [
    Stretch::UltraCondensed,
    Stretch::ExtraCondensed,
    Stretch::Condensed,
    Stretch::SemiCondensed,
    Stretch::Normal,
    Stretch::SemiExpanded,
    Stretch::Expanded,
    Stretch::ExtraExpanded,
    Stretch::UltraExpanded,
];

impl FontContext {
    pub fn new() -> Self {
        let mut db = Database::new();
        db.load_system_fonts();
        Self::with(db)
    }

    /// The fonts another process has found; looking for them takes long.
    pub fn from_installed(list: Vec<Installed>) -> Self {
        let mut db = Database::new();
        for f in list {
            db.push_face_info(FaceInfo {
                id: fontdb::ID::dummy(),
                source: fontdb::Source::File(f.path.into()),
                index: f.index,
                families: f.families.into_iter().map(|n| (n, Language::English_UnitedStates)).collect(),
                post_script_name: f.name,
                style: [FaceStyle::Normal, FaceStyle::Italic, FaceStyle::Oblique][usize::from(f.style.min(2))],
                weight: Weight(f.weight),
                stretch: STRETCHES[usize::from(f.stretch.clamp(1, 9)) - 1],
                monospaced: f.monospaced,
            });
        }
        Self::with(db)
    }

    pub fn installed(&self) -> Vec<Installed> {
        let one = |f: &FaceInfo| {
            let (fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _)) = &f.source else { return None };
            Some(Installed {
                path: path.to_str()?.to_string(),
                index: f.index,
                families: f.families.iter().map(|(n, _)| n.clone()).collect(),
                name: f.post_script_name.clone(),
                style: match f.style {
                    FaceStyle::Normal => 0,
                    FaceStyle::Italic => 1,
                    FaceStyle::Oblique => 2,
                },
                weight: f.weight.0,
                stretch: f.stretch.to_number(),
                monospaced: f.monospaced,
            })
        };
        self.lock().db.faces().filter_map(one).collect()
    }

    /// Drops what can be made again, for pages that nobody looks at.
    pub fn forget(&self) {
        let mut i = self.lock();
        (i.words, i.word_count) = (HashMap::default(), 0);
        *write(&i.glyphs) = Glyphs::default();
    }

    fn with(db: Database) -> Self {
        let mut names = HashMap::default();
        for f in db.faces() {
            for (n, _) in &f.families {
                names.entry(n.to_lowercase()).or_insert_with(|| n.clone());
            }
        }
        let glyphs = Arc::<RwLock<Glyphs>>::default();
        let inner = Mutex::new(Inner {
            db,
            names,
            faces: Vec::new(),
            face_index: HashMap::default(),
            fallback: HashMap::default(),
            web_index: HashMap::default(),
            free_faces: Vec::new(),
            small: HashMap::default(),
            sized: HashMap::default(),
            sets: Vec::new(),
            specs: HashMap::default(),
            recent: Default::default(),
            spec_list: Vec::new(),
            words: HashMap::default(),
            word_count: 0,
            inks: HashMap::default(),
            glyphs: glyphs.clone(),
            shape: ShapeContext::new(),
            scale: ScaleContext::new(),
        });
        FontContext { inner, glyphs }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // The caches stay consistent even if a panic interrupted an insertion.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Bitmap of a glyph at `size` pixels, shifted right by `sub`/4 pixel.
    /// Pictures of letters: font, letter and quarter of a pixel.
    pub fn glyphs(&self, all: impl Iterator<Item = (u16, u16, u8)>, size: f32) -> Vec<Option<Arc<GlyphImage>>> {
        let mut missing = false;
        let known = self.glyphs.read().unwrap_or_else(PoisonError::into_inner);
        let one = |(font, glyph, sub): (u16, u16, u8)| {
            let key = (font, glyph, size.to_bits(), sub);
            let image = known.all.get(&key).cloned();
            missing |= image.is_none();
            (key, image)
        };
        let out: Vec<_> = all.map(one).collect();
        drop(known);
        if !missing {
            return out.into_iter().map(|(_, i)| i.flatten()).collect();
        }
        let mut i = self.lock();
        out.into_iter()
            .map(|((font, glyph, _, sub), known)| known.unwrap_or_else(|| i.glyph(font, glyph, size, sub)))
            .collect()
    }

    /// The shape of a letter, its origin at zero and `y` growing downwards.
    pub fn outline(&self, font: u16, glyph: u16, size: f32, hint: bool) -> Option<Shape> {
        use swash::zeno::{Command, PathData};
        let mut i = self.lock();
        let i = &mut *i;
        let face = i.faces.get(font as usize)?;
        let size = size.clamp(0.0, 4000.0);
        let size = size * face.scale;
        let mut scaler = i.scale.builder(face.font()).size(size).hint(hint).variations(face.variations()).build();
        let mut o = scaler.scale_outline(glyph)?;
        if face.embolden {
            o.embolden(size / 36.0, size / 36.0);
        }
        if face.oblique {
            o.transform(&Transform::skew(Angle::from_degrees(14.0), Angle::ZERO));
        }
        let mut s = Shape::default();
        let t = resvg::tiny_skia::Transform::identity();
        let p = |v: Vector| [f64::from(v.x), -f64::from(v.y)];
        for c in o.path().commands() {
            match c {
                Command::MoveTo(a) => s.add(op::MOVE, &p(a), t),
                Command::LineTo(a) => s.add(op::LINE, &p(a), t),
                Command::QuadTo(a, b) => s.add(op::QUAD, &[p(a), p(b)].concat(), t),
                Command::CurveTo(a, b, c) => s.add(op::CUBIC, &[p(a), p(b), p(c)].concat(), t),
                Command::Close => s.add(op::CLOSE, &[], t),
            }
        }
        Some(s)
    }

    /// `(cached words, glyph bitmaps, bitmap bytes)` for the memory page.
    pub fn stats(&self) -> (usize, usize, usize) {
        let i = self.lock();
        let g = i.glyphs.read().unwrap_or_else(PoisonError::into_inner);
        (i.word_count, g.all.len(), g.bytes)
    }
}

impl TextBackend for FontContext {
    fn outline(&self, font: u16, glyph: u16, size: f32) -> Option<Path> {
        self.outline(font, glyph, size, false)?.finish()
    }

    fn shape(&self, text: &str, style: &ComputedStyle) -> Arc<Shaped> {
        self.lock().shape_cached(text, style, None)
    }

    fn shape_many(&self, style: &ComputedStyle, work: &mut dyn FnMut(&mut Shaper)) {
        let mut i = self.lock();
        let spec = i.spec(style, None);
        work(&mut |t| i.shape_as(t, spec, style));
    }

    fn metrics(&self, style: &ComputedStyle) -> Metrics {
        let mut i = self.lock();
        let spec = i.spec(style, None);
        i.spec_list[spec as usize].metrics
    }

    fn formula(&self, style: &ComputedStyle) -> Sizes {
        self.lock().formula(style, None)
    }

    fn ink(&self, s: &Shaped) -> (f32, f32) {
        self.lock().ink(s)
    }

    fn grown(&self, c: char, style: &ComputedStyle, size: f32, upright: bool) -> Option<Arc<Shaped>> {
        self.lock().grown(c, style, None, size, upright)
    }

    fn lean(&self, s: &Shaped) -> f32 {
        self.lock().lean(s)
    }
}

impl Face {
    /// The table for formulas, and pixels per unit.
    fn math(&self, size: f32) -> Option<(Table<'_>, f32)> {
        let font = self.font();
        let t = Table::parse(font.table(swash::tag_from_bytes(b"MATH"))?)?;
        Some((t, size * self.scale / f32::from(font.metrics(&[]).units_per_em).max(1.0)))
    }
}

impl Inner {
    fn formula(&mut self, s: &ComputedStyle, set: Option<&Arc<FontSet>>) -> Sizes {
        let spec = self.spec(s, set);
        let spec = &self.spec_list[spec as usize];
        let own = spec.faces.first().and_then(|f| self.faces.get(*f as usize)).and_then(|f| f.math(s.font_size));
        own.and_then(|(t, k)| Sizes::of(&t, k)).unwrap_or_else(|| Sizes::plain(&spec.metrics, s.font_size))
    }

    fn ink(&mut self, s: &Shaped) -> (f32, f32) {
        let mut out: Option<(f32, f32)> = None;
        for g in &s.glyphs {
            let Some(face) = self.faces.get(g.font as usize) else { continue };
            let key = (g.font, g.id, s.size.to_bits());
            let own = match self.inks.get(&key) {
                Some(i) => *i,
                None => {
                    let size = s.size.clamp(0.0, 4000.0) * face.scale;
                    let scaler = self.scale.builder(face.font()).size(size).variations(face.variations());
                    let own = scaler.build().scale_outline(g.id).map(|o| o.bounds()).filter(|b| b.max.y > b.min.y);
                    if self.inks.len() > 5000 {
                        self.inks.clear();
                    }
                    let own = own.map(|b| (b.max.y, -b.min.y));
                    self.inks.insert(key, own);
                    own
                }
            };
            if let Some((a, b)) = own {
                let (a, b) = (a + g.y, b - g.y);
                out = Some(out.map_or((a, b), |o| (o.0.max(a), o.1.max(b))));
            }
        }
        out.unwrap_or_default()
    }

    fn grown(
        &mut self,
        c: char,
        s: &ComputedStyle,
        set: Option<&Arc<FontSet>>,
        size: f32,
        upright: bool,
    ) -> Option<Arc<Shaped>> {
        let spec = self.spec(s, set);
        let faces = self.spec_list[spec as usize].faces.clone();
        let f = self.face_for(c, false, &faces, s.font_weight >= 600, s.italic);
        let face = self.faces.get(f as usize)?;
        let font = face.font();
        let (t, k) = face.math(s.font_size)?;
        let g = crate::formula::grown(&t, font.charmap().map(c), size, upright, k)?;
        let wide = font.glyph_metrics(&[]).scale(s.font_size * face.scale);
        let mut width = if upright { 0.0 } else { g.size };
        let one = |(id, at): (u16, f32)| {
            let at = if upright { (0.0, at) } else { (at, 0.0) };
            Glyph { id, font: f, x: at.0, y: at.1 }
        };
        if upright {
            width = g.parts.iter().map(|p| wide.advance_width(p.0)).fold(0.0, f32::max);
        }
        let mut glyphs: Vec<Glyph> = g.parts.into_iter().map(one).collect();
        if upright && glyphs.len() > 1 {
            // Pieces begin at different heights; what counts is their lower end.
            for g in &mut glyphs {
                let alone = Shaped { glyphs: [Glyph { y: 0.0, ..*g }].into(), ..empty(s.font_size) };
                g.y += self.ink(&alone).1;
            }
        }
        Some(Arc::new(Shaped { text: c.to_string().into(), glyphs: glyphs.into(), width, ..empty(s.font_size) }))
    }

    fn lean(&self, s: &Shaped) -> f32 {
        let own = |g: &Glyph| {
            let (t, k) = self.faces.get(g.font as usize)?.math(s.size)?;
            Some(crate::formula::lean(&t, g.id, k))
        };
        s.glyphs.last().and_then(own).unwrap_or(0.0)
    }

    fn shape_cached(&mut self, text: &str, style: &ComputedStyle, set: Option<&Arc<FontSet>>) -> Arc<Shaped> {
        let spec = self.spec(style, set);
        self.shape_as(text, spec, style)
    }

    fn shape_as(&mut self, text: &str, spec: u32, style: &ComputedStyle) -> Arc<Shaped> {
        if let Some(s) = self.words.get(&spec).and_then(|w| w.get(text)) {
            return s.clone();
        }
        let text: Arc<str> = text.into();
        let shaped = Arc::new(self.shape(&text, spec, style));
        if self.word_count >= MAX_WORDS {
            self.words.clear();
            self.word_count = 0;
        }
        self.word_count += 1;
        self.words.entry(spec).or_default().insert(text, shaped.clone());
        shaped
    }

    fn web_face(&mut self, f: &WebFont, s: &ComputedStyle, colors: Option<Colors>) -> Option<u16> {
        let (weight, italic) = (s.font_weight, s.italic);
        let fakes = |w: Word| s.words.get(w) != "none";
        let bold = weight >= 600 && f.cut.weight.1 < 600 && fakes(Word::FakeBold);
        let font = FontRef::from_index(&f.data.bytes, 0)?;
        // Some fonts have other shapes for small letters than for large ones.
        // Whole steps are enough, as each one is a face of its own.
        let has_sizes = fakes(Word::OpticalSize) && font.variations().any(|v| v.tag() == SIZE);
        let size = if has_sizes { s.font_size.round().clamp(1.0, 200.0) as u8 } else { 0 };
        let oblique = italic && !f.cut.italic && fakes(Word::FakeItalic);
        let key = (f.data.id, bold, oblique, weight, size, s.font_width.to_bits(), s.font_axes.clone(), colors);
        if let Some(i) = self.web_index.get(&key) {
            return Some(*i);
        }
        let wanted = |tag: u32| match s.font_axes.iter().rev().find(|a| a.0 == tag) {
            Some(a) => Some(f32::from_bits(a.1)),
            None if tag == WEIGHT => Some(weight.clamp(f.cut.weight.0, f.cut.weight.1) as f32),
            None if tag == WIDTH => Some(s.font_width),
            None if tag == SIZE => Some(f32::from(size)),
            None => None,
        };
        let axis = |v: swash::Variation| Some((v.tag(), wanted(v.tag())?.clamp(v.min_value(), v.max_value())));
        let axes = font.variations().filter_map(axis).collect();
        // Another file with these colours as the first ones.
        let mut data: Arc<dyn AsRef<[u8]> + Send + Sync> = f.data.clone();
        let mut font = font;
        let painted = key.7.as_ref().and_then(|c| painted(&f.data.bytes, c)).map(Arc::new);
        if let Some(p) = &painted {
            font = FontRef::from_index(p, 0)?;
            data = p.clone();
        }
        let pictures = crate::colored::has_pictures(&font);
        let face =
            Face { offset: font.offset, key: font.key, embolden: bold, oblique, scale: 1.0, axes, data, pictures };
        let i = match self.free_faces.pop() {
            Some(i) => {
                self.faces[i as usize] = face;
                i
            }
            None => {
                self.faces.push(face);
                u16::try_from(self.faces.len() - 1).ok()?
            }
        };
        self.web_index.insert(key, i);
        Some(i)
    }

    /// Remembers a page's fonts and drops those of pages that are gone.
    fn register(&mut self, set: &Arc<FontSet>) {
        if self.sets.iter().any(|s| s.as_ptr() == Arc::as_ptr(set)) {
            return;
        }
        self.sets.retain(|s| s.strong_count() > 0);
        self.sets.push(Arc::downgrade(set));
        let sets: Vec<_> = self.sets.iter().filter_map(Weak::upgrade).collect();
        let alive = |id: u64| sets.iter().any(|s| s.fonts.iter().any(|f| f.data.id == id));
        let dead: Vec<_> = self.web_index.iter().filter(|(k, _)| !alive(k.0)).map(|(k, i)| (k.clone(), *i)).collect();
        if dead.is_empty() {
            return;
        }
        for (k, _) in &dead {
            self.web_index.remove(k);
        }
        let mut gone: Vec<u16> = dead.iter().map(|d| d.1).collect();
        gone.extend(dead.iter().filter_map(|d| self.small.remove(&d.1)));
        self.sized.retain(|k, i| {
            let stays = dead.iter().all(|d| d.1 != k.0);
            if !stays {
                gone.push(*i);
            }
            stays
        });
        for i in &gone {
            self.faces[*i as usize].data = Arc::new(Vec::new());
            self.free_faces.push(*i);
        }
        // Slots are reused, so nothing may refer to the old contents.
        let mut g = write(&self.glyphs);
        g.all.retain(|k, _| !gone.contains(&k.0));
        g.bytes = g.all.values().flatten().map(|g| g.data.len()).sum();
        drop(g);
        self.inks.clear();
        self.words.clear();
        self.word_count = 0;
        self.specs.clear();
        self.recent = Default::default();
        self.spec_list.clear();
    }

    fn face(&mut self, id: fontdb::ID, bold: bool, italic: bool, weight: u16) -> Option<u16> {
        let key = (id, bold, italic, weight);
        if let Some(i) = self.face_index.get(&key) {
            return Some(*i);
        }
        let info = self.db.face(id)?;
        let (real_weight, real_italic) = (info.weight.0, info.style != FaceStyle::Normal);
        // SAFETY: the mapping is read-only. Like every program that maps system
        // fonts, this relies on font files not being truncated in place.
        let (data, index) = unsafe { self.db.make_shared_face_data(id)? };
        let font = FontRef::from_index((*data).as_ref(), index as usize)?;
        let weight_axis =
            font.variations().find(|v| v.tag() == WEIGHT).map(|v| (weight as f32).clamp(v.min_value(), v.max_value()));
        let face = Face {
            offset: font.offset,
            key: font.key,
            embolden: weight_axis.is_none() && bold && real_weight < 600,
            oblique: italic && !real_italic,
            scale: 1.0,
            axes: weight_axis.map(|w| (WEIGHT, w)).into_iter().collect(),
            pictures: font.offset == 0 && crate::colored::has_pictures(&font),
            data,
        };
        let i = u16::try_from(self.faces.len()).ok()?;
        self.faces.push(face);
        self.face_index.insert(key, i);
        Some(i)
    }

    /// `fakes`: whether letters may be made fat and slanted.
    fn find_family(
        &mut self,
        family: &str,
        (bold, italic): (bool, bool),
        weight: u16,
        fakes: (bool, bool),
    ) -> Option<u16> {
        let name = self.names.get(family)?;
        let style = if italic { FaceStyle::Italic } else { FaceStyle::Normal };
        let id = self.db.query(&Query {
            families: &[Family::Name(name)],
            weight: Weight(weight),
            stretch: Stretch::Normal,
            style,
        })?;
        self.face(id, bold && fakes.0, italic && fakes.1, weight)
    }

    /// The same font for small capitals.
    fn small_face(&mut self, face: u16) -> u16 {
        if let Some(i) = self.small.get(&face) {
            return *i;
        }
        let f = &self.faces[face as usize];
        let new = Face { data: f.data.clone(), axes: f.axes.clone(), scale: 0.7 * f.scale, ..*f };
        let Ok(i) = u16::try_from(self.faces.len()) else { return face };
        self.faces.push(new);
        self.small.insert(face, i);
        i
    }

    /// How much larger a font has to be so that its letters are as large as the
    /// page wants with `font-size-adjust`. `first`: the font of the page.
    fn adjusted(&self, face: u16, first: u16, s: &ComputedStyle) -> f32 {
        let said = s.words.get(Word::SizeAdjust);
        if said == "none" {
            return 1.0;
        }
        let (what, v) = said.rsplit_once(' ').unwrap_or(("ex-height", said));
        let part = |face: u16| {
            let f = self.faces[face as usize].font();
            let (m, g) = (f.metrics(&[]), f.glyph_metrics(&[]));
            let em = f32::from(m.units_per_em).max(1.0);
            let wide = |c: char| g.advance_width(f.charmap().map(c));
            let v = match what {
                "cap-height" => m.cap_height,
                "ch-width" => wide('0'),
                "ic-width" | "ic-height" => wide('水'),
                _ => m.x_height,
            };
            v / em
        };
        let wanted = v.parse().unwrap_or_else(|_| part(first));
        let own = part(face);
        if own > 0.0 { (wanted / own).clamp(0.0, 100.0) } else { 1.0 }
    }

    /// The same font in another size.
    fn sized_face(&mut self, face: u16, scale: f32) -> u16 {
        if (scale - 1.0).abs() < 0.0005 {
            return face;
        }
        let key = (face, scale.to_bits());
        if let Some(i) = self.sized.get(&key) {
            return *i;
        }
        // An animation could make new ones for ever.
        if self.sized.len() > 2000 {
            return face;
        }
        let f = &self.faces[face as usize];
        let new = Face { data: f.data.clone(), axes: f.axes.clone(), scale: f.scale * scale, ..*f };
        let Ok(i) = u16::try_from(self.faces.len()) else { return face };
        self.faces.push(new);
        self.sized.insert(key, i);
        i
    }

    fn spec(&mut self, s: &ComputedStyle, set: Option<&Arc<FontSet>>) -> u32 {
        let words = s.words.of_fonts();
        let is_it = |k: &SpecKey| {
            k.size == s.font_size.to_bits()
                && k.weight == s.font_weight
                && k.italic == s.italic
                && k.set == set.map_or(0, |s| s.id)
                && k.width == s.font_width.to_bits()
                && k.spacing == s.letter_spacing.to_bits()
                && (Arc::ptr_eq(&k.families, &s.font_family) || k.families == s.font_family)
                && (Arc::ptr_eq(&k.axes, &s.font_axes) || k.axes == s.font_axes)
                && (Arc::ptr_eq(&k.words, &words) || k.words == words)
        };
        if let Some(r) = self.recent.iter().flatten().find(|r| is_it(&r.0)) {
            return r.1;
        }
        let key = SpecKey {
            set: set.map_or(0, |s| s.id),
            families: s.font_family.clone(),
            size: s.font_size.to_bits(),
            weight: s.font_weight,
            width: s.font_width.to_bits(),
            axes: s.font_axes.clone(),
            italic: s.italic,
            spacing: s.letter_spacing.to_bits(),
            words,
        };
        let i = self.find_spec(s, set, &key);
        self.recent.rotate_right(1);
        self.recent[0] = Some((key, i));
        i
    }

    fn find_spec(&mut self, s: &ComputedStyle, set: Option<&Arc<FontSet>>, key: &SpecKey) -> u32 {
        if let Some(i) = self.specs.get(key) {
            return *i;
        }
        if let Some(set) = set {
            self.register(set);
        }
        let bold = s.font_weight >= 600;
        let fakes = [Word::FakeBold, Word::FakeItalic].map(|w| s.words.get(w) != "none").into();
        let mut faces: Vec<u16> = Vec::new();
        for fam in s.font_family.split(',').chain(["serif", "sans-serif"]) {
            let web = set.map(|s2| s2.matching(fam, s)).unwrap_or_default();
            if !web.is_empty() {
                for f in web {
                    let colors = set.and_then(|all| all.colors(f, s));
                    faces.extend(self.web_face(f, s, colors));
                }
                continue;
            }
            let own = std::iter::once(fam).filter(|f| self.names.contains_key(*f)).collect::<Vec<_>>();
            for name in own.iter().chain(aliases(fam)) {
                if let Some(f) = self.find_family(name, (bold, s.italic), s.font_weight, fakes) {
                    if !faces.contains(&f) {
                        faces.push(f);
                    }
                    break;
                }
            }
        }
        if faces.is_empty() {
            // No known family at all: any font beats no text.
            let ids: Vec<_> = self.db.faces().map(|f| f.id).collect();
            faces.extend(ids.into_iter().find_map(|id| self.face(id, bold, s.italic, s.font_weight)));
        }
        let sized = |f: &u16| self.face_metrics(*f, s.font_size * self.adjusted(*f, *f, s));
        let metrics = faces.first().map(sized).unwrap_or(Metrics {
            ascent: s.font_size * 0.8,
            descent: s.font_size * 0.2,
            line_gap: 0.0,
            x_height: s.font_size * 0.5,
            cap_height: s.font_size * 0.7,
            underline_offset: 1.0,
            underline_size: 1.0,
        });
        // Animated font sizes must not grow the tables forever.
        if self.spec_list.len() > 4096 {
            self.specs.clear();
            self.recent = Default::default();
            self.spec_list.clear();
            self.words.clear();
            self.word_count = 0;
        }
        let i = self.spec_list.len() as u32;
        let small = match s.words.get(Word::Caps) {
            "small-caps" | "petite-caps" => Small::Lower,
            "all-small-caps" | "all-petite-caps" => Small::All,
            _ => Small::None,
        };
        let has_own = |f: &u16| {
            let tag = swash::tag_from_bytes(b"smcp");
            self.faces[*f as usize].font().features().any(|x| x.tag() == tag)
        };
        let small =
            if s.words.get(Word::FakeCaps) == "none" || small != Small::None && faces.first().is_some_and(has_own) {
                Small::None
            } else {
                small
            };
        self.spec_list.push(Spec { faces: faces.into(), metrics, features: features(s).into(), small });
        self.specs.insert(key.clone(), i);
        i
    }

    fn face_metrics(&self, face: u16, size: f32) -> Metrics {
        let m = self.faces[face as usize].font().metrics(&[]).scale(size);
        Metrics {
            // Rounded like in other browsers, so text rows land on whole pixels.
            ascent: m.ascent.round(),
            descent: m.descent.abs().round(),
            line_gap: m.leading.max(0.0).round(),
            x_height: if m.x_height > 0.0 { m.x_height } else { size * 0.5 },
            cap_height: if m.cap_height > 0.0 { m.cap_height } else { m.ascent },
            underline_offset: (-m.underline_offset).max(1.0),
            underline_size: m.stroke_size.max(1.0),
        }
    }

    fn has(&self, face: u16, c: char) -> bool {
        self.faces[face as usize].font().charmap().map(c) != 0
    }

    /// `picture`: whether it is to be a coloured one.
    fn face_for(&mut self, c: char, picture: bool, faces: &[u16], bold: bool, italic: bool) -> u16 {
        let first = faces.first().copied().unwrap_or(0);
        // Private use characters mean something only in the page's own font.
        // The rare kinds of spaces are missing in many fonts.
        if matches!(c, ' ' | '\u{A0}') {
            return faces.iter().find(|f| self.has(**f, ' ')).copied().unwrap_or(first);
        }
        if c.is_control() || c.is_whitespace() && self.has(first, c) {
            return first;
        }
        if matches!(c, '\u{E000}'..='\u{F8FF}') {
            return faces.iter().find(|f| self.has(**f, c)).copied().unwrap_or(first);
        }
        // For pictures only fonts count that have some.
        let fits = |f: &&u16| (!picture || self.faces[**f as usize].is_colored()) && self.has(**f, c);
        if let Some(f) = faces.iter().find(fits) {
            return *f;
        }
        let key = (c, picture, bold, italic);
        if let Some(f) = self.fallback.get(&key) {
            return f.unwrap_or(first);
        }
        let weight = if bold { 700 } else { 400 };
        let emoji = FALLBACK.iter().filter(|f| f.contains("emoji"));
        let others = FALLBACK.iter().filter(|f| !f.contains("emoji"));
        let order: Vec<&&str> = if picture { emoji.chain(others).collect() } else { others.chain(emoji).collect() };
        let mut found = None;
        for name in order {
            if let Some(f) = self.find_family(name, (bold, italic), weight, (true, true)).filter(|f| self.has(*f, c)) {
                found = Some(f);
                break;
            }
        }
        if found.is_none() {
            // Look into the files directly; only a hit becomes a loaded face.
            let hit = self.db.faces().map(|f| f.id).find(|id| {
                self.db
                    .with_face_data(*id, |data, index| {
                        FontRef::from_index(data, index as usize).is_some_and(|f| f.charmap().map(c) != 0)
                    })
                    .unwrap_or(false)
            });
            found = hit.and_then(|id| self.face(id, bold, italic, weight));
        }
        self.fallback.insert(key, found);
        found.unwrap_or(first)
    }

    fn shape(&mut self, source: &Arc<str>, spec: u32, style: &ComputedStyle) -> Shaped {
        let text: &str = source;
        let Spec { faces, features, small, .. } = &self.spec_list[spec as usize];
        let how = (faces.clone(), features.clone(), *small);
        let (faces, size) = (&how.0, style.font_size);
        let mut glyphs = Vec::with_capacity(text.len());
        if faces.is_empty() || size <= 0.0 {
            return Shaped { text: source.clone(), glyphs: Box::default(), width: 0.0, size, tall: None };
        }
        let mut width = 0.0;
        if crate::bidi::has_rtl(text) {
            for (range, rtl) in crate::bidi::visual_runs(text) {
                let part = self.shape_run(&text[range], &how, style, rtl, width, &mut glyphs);
                width += part;
            }
        } else {
            width = self.shape_run(text, &how, style, false, 0.0, &mut glyphs);
        }
        let mut tall: Option<(f32, f32)> = None;
        let mut last = faces.first().copied();
        for g in &glyphs {
            if last != Some(g.font) {
                let m = self.face_metrics(g.font, size * self.faces[g.font as usize].scale);
                let above = m.ascent + (m.line_gap / 2.0).floor();
                let (a, b) = tall.unwrap_or_default();
                tall = Some((a.max(above), b.max(m.ascent + m.descent + m.line_gap - above)));
            }
            last = Some(g.font);
        }
        Shaped { text: source.clone(), glyphs: glyphs.into(), width, size, tall }
    }

    /// Glyphs of text in one direction, starting at `x`. Returns its width.
    fn shape_run(
        &mut self,
        text: &str,
        (faces, features, small): &(Arc<[u16]>, Arc<[Feature]>, Small),
        style: &ComputedStyle,
        rtl: bool,
        x: f32,
        glyphs: &mut Vec<Glyph>,
    ) -> f32 {
        let (bold, italic, size) = (style.font_weight >= 600, style.italic, style.font_size);
        let clean: String;
        // Soft hyphens are only seen at the end of a line, as hyphens.
        let is_unseen = |c: char| c == '\u{AD}' || crate::bidi::is_control(c);
        let text = if text.contains(is_unseen) || rtl {
            let c = text.chars().filter(|c| !is_unseen(*c));
            clean = c.map(|c| if rtl { crate::bidi::mirror(c) } else { c }).collect();
            &clean
        } else {
            text
        };
        // Small capitals are large letters in a smaller size.
        let (mut capitals, mut is_small) = (String::new(), Vec::new());
        let text = if *small == Small::None {
            text
        } else {
            for c in text.chars() {
                let at = capitals.len();
                capitals.extend(c.to_uppercase());
                let lower = c.is_lowercase() || *small == Small::All && (c.is_uppercase() || c.is_ascii_digit());
                is_small.extend(std::iter::repeat_n(lower, capitals.len() - at));
            }
            &capitals
        };
        let from = glyphs.len();
        let start_x = x;
        let mut x = 0.0;
        // Split into runs of one font; marks and joiners stay with their base.
        let mut runs: Vec<(u16, usize)> = Vec::new();
        for (i, c) in text.char_indices() {
            let attached = matches!(c, '\u{200D}' | '\u{20E3}' | '\u{FE00}'..='\u{FE0F}' | '\u{0300}'..='\u{036F}' | '\u{1F3FB}'..='\u{1F3FF}');
            if attached && !runs.is_empty() {
                continue;
            }
            let picture = match text[i + c.len_utf8()..].chars().next() {
                Some('\u{FE0E}') => false,
                Some('\u{FE0F}') => !c.is_ascii() || text[i..].chars().nth(2) == Some('\u{20E3}'),
                _ => is_emoji(c),
            };
            let f = self.face_for(c, picture, faces, bold, italic);
            let f = match style.words.own_text(Word::SizeAdjust) {
                Some(_) => self.sized_face(f, self.adjusted(f, faces.first().copied().unwrap_or(f), style)),
                None => f,
            };
            let f = if is_small.get(i) == Some(&true) { self.small_face(f) } else { f };
            if runs.last().is_none_or(|r| r.0 != f) {
                runs.push((f, i));
            }
        }
        for (n, (f, start)) in runs.iter().enumerate() {
            let end = runs.get(n + 1).map_or(text.len(), |r| r.1);
            let run = &text[*start..end];
            let face = &self.faces[*f as usize];
            let script = run
                .chars()
                .map(|c| c.script())
                .find(|s| {
                    !matches!(
                        s,
                        swash::text::Script::Common | swash::text::Script::Inherited | swash::text::Script::Unknown
                    )
                })
                .unwrap_or(swash::text::Script::Latin);
            let direction = if rtl { Direction::RightToLeft } else { Direction::LeftToRight };
            let mut shaper = self
                .shape
                .builder(face.font())
                .script(script)
                .direction(direction)
                .size(size * face.scale)
                .variations(face.variations())
                .features(features.iter().copied())
                .build();
            shaper.add_str(run);
            shaper.shape_with(|cluster| {
                let first = x;
                for g in cluster.glyphs {
                    glyphs.push(Glyph { id: g.id, font: *f, x: x + g.x, y: g.y });
                    x += g.advance;
                }
                x += style.letter_spacing;
                if rtl {
                    // Clusters come in reading order: count from the right.
                    let n = glyphs.len() - cluster.glyphs.len();
                    glyphs[n..].iter_mut().for_each(|g| g.x -= first + x);
                }
            });
        }
        // Each is now its offset from the right edge.
        glyphs[from..].iter_mut().for_each(|g| g.x += start_x + if rtl { x } else { 0.0 });
        x
    }

    fn glyph(&mut self, font: u16, glyph: u16, size: f32, sub: u8) -> Option<Arc<GlyphImage>> {
        let key = (font, glyph, size.to_bits(), sub);
        if let Some(g) = write(&self.glyphs).all.get(&key) {
            return g.clone();
        }
        let face = self.faces.get(font as usize)?;
        // Glyphs beyond this size would be one-off multi-megabyte bitmaps.
        let size = size.clamp(0.0, 1000.0) * face.scale;
        // The newer kind is unknown to the other crate.
        let picture = if face.pictures {
            let lean = if face.oblique { 14f32.to_radians().tan() } else { 0.0 };
            crate::colored::paint((*face.data).as_ref(), glyph, size, &face.axes, (f32::from(sub) / 4.0, lean))
        } else {
            None
        };
        let mut scaler = self.scale.builder(face.font()).size(size).hint(true).variations(face.variations()).build();
        let mut render =
            Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline]);
        render.format(Format::Alpha).offset(Vector::new(sub as f32 / 4.0, 0.0));
        if face.embolden {
            render.embolden(size / 36.0);
        }
        if face.oblique {
            render.transform(Some(Transform::skew(Angle::from_degrees(14.0), Angle::ZERO)));
        }
        let usual = || {
            render.render(&mut scaler, glyph).map(|i| GlyphImage {
                left: i.placement.left,
                top: i.placement.top,
                width: i.placement.width,
                height: i.placement.height,
                color: i.content == swash::scale::image::Content::Color,
                data: i.data,
            })
        };
        let image = picture.or_else(usual).map(Arc::new);
        let bytes = image.as_ref().map_or(0, |i| i.data.len());
        let mut g = write(&self.glyphs);
        if g.bytes + bytes > MAX_GLYPH_BYTES {
            *g = Glyphs::default();
        }
        g.bytes += bytes;
        g.all.insert(key, image.clone());
        image
    }
}

#[cfg(test)]
mod tests {
    use super::{face_distance, painted};

    #[test]
    fn colors_of_fonts() {
        // One table with two palettes of two colours each.
        let mut font = b"\0\x01\0\0\0\x01\0\0\0\0\0\0CPAL\0\0\0\0\0\0\0\x1C\0\0\0\x20".to_vec();
        font.extend(b"\0\0\0\x02\0\x02\0\x04\0\0\0\x10\0\0\0\x02".iter().chain(&[1; 8]).chain(&[2; 8]));
        let new = painted(&font, &(1, vec![(1, 0x4433_2211), (2, 0)])).expect("a font");
        assert_eq!((&new[40..42], &new[52..]), (&[0, 2][..], &[2, 2, 2, 2, 0x11, 0x22, 0x33, 0x44][..]));
        assert_eq!(painted(&font, &(2, Vec::new())), None);
        // Whatever a file says, it must not lead outside of it.
        for i in 0..font.len() {
            painted(&font[..i], &(1, vec![(1, 0)]));
            for v in [0, 1, 0x7F, 0xFF] {
                let mut bad = font.clone();
                bad[i] = v;
                painted(&bad, &(1, vec![(1, 0), (0, 0)]));
            }
        }
    }

    #[test]
    fn font_matching_order() {
        let best = |want: u16, have: &[u16]| {
            have.iter().copied().min_by_key(|w| face_distance((*w, *w), false, want, false)).expect("fonts")
        };
        assert_eq!(best(400, &[300, 500, 700]), 500);
        assert_eq!(best(500, &[400, 700]), 400);
        assert_eq!(best(300, &[200, 400]), 200);
        assert_eq!(best(600, &[500, 800]), 800);
        assert_eq!(best(700, &[400, 500]), 500);
        assert_eq!(face_distance((100, 900), false, 650, false), 0);
        assert!(face_distance((400, 400), true, 400, true) < face_distance((400, 400), false, 400, true));
    }
}
