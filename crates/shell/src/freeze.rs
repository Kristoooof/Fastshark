//! Tabs that nobody has looked at for long give their memory back. What stays
//! is the address, a small picture and what the user did to the page.

use crate::proto::Frozen;
use crate::sites;
use crate::wire::{Blob, In, Wire};
use fastshark_engine::paint::Rect;
use fastshark_engine::state::State;
use fastshark_engine::{Url, avif, dom::Document};
use std::time::Duration;

/// A tab in the background is frozen after this time.
pub const AFTER: Duration = Duration::from_secs(600);
/// A page that does not say how it looks in this time is left alone.
pub const PATIENCE: Duration = Duration::from_secs(10);
/// Larger pictures are made smaller; nobody can tell at this quality.
const MAX_PIXELS: f32 = 2_100_000.0;
/// Forms with more in them are not brought back.
const MAX_KEPT: usize = 4 << 20;

/// How much smaller the picture of a page is made.
pub fn shrink(width: f32, height: f32) -> f32 {
    (MAX_PIXELS / (width * height).max(1.0)).sqrt().min(1.0)
}

/// What a tab keeps instead of its page.
pub struct Kept {
    /// The load that brought the page.
    pub document: u64,
    pub picture: Vec<u8>,
    origin: String,
    done: Blob,
}

impl Kept {
    /// Bytes in use.
    pub fn size(&self) -> usize {
        self.picture.len() + self.done.0.len()
    }

    /// What the page at `url` may know: only its own origin gets it back.
    pub fn done(&self, document: u64, url: &Url) -> Blob {
        let same = self.document == document && sites::origin(url) == self.origin;
        if same { self.done.clone() } else { Blob::default() }
    }
}

/// Packs what the process of the page says. It may say anything, so the
/// picture comes as plain pixels, and only this program's own files are ever
/// unpacked. Takes half a second.
pub fn pack(document: u64, url: &Url, f: &Frozen) -> Option<Kept> {
    let count = (f.width as usize).checked_mul(f.height as usize)?.checked_mul(4)?;
    if count == 0 || count != f.pixels.0.len() || count as f32 > MAX_PIXELS * 4.5 {
        return None;
    }
    let pixels: Vec<u32> = f.pixels.0.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)).collect();
    let picture = avif::pack(f.width, f.height, &pixels)?;
    let done = if f.done.0.len() <= MAX_KEPT { f.done.clone() } else { Blob::default() };
    Some(Kept { document, picture, origin: sites::origin(url), done })
}

/// The address that starts a film on YouTube where it was. Other pages are
/// told by `done`.
pub fn address(url: &Url, film: f32) -> Option<Url> {
    let host = url.host_str()?;
    let is_youtube = host == "youtube.com" || host.ends_with(".youtube.com");
    let is_film = is_youtube && url.path() == "/watch" || host == "youtu.be" && url.path().len() > 1;
    if !is_film || !matches!(url.scheme(), "http" | "https") || !(1.0..1e7).contains(&film) {
        return None;
    }
    let mut new = url.clone();
    let old: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    new.query_pairs_mut()
        .clear()
        .extend_pairs(old.iter().filter(|(k, _)| k != "t" && k != "start"))
        .append_pair("t", &format!("{}s", film as u32));
    Some(new)
}

/// A picture as it is drawn while the page is away.
pub struct Still {
    pub tab: u64,
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

impl Still {
    pub fn new(tab: u64, k: &Kept) -> Option<Still> {
        let (w, h, pixels) = avif::unpack(&k.picture)?;
        Some(Still { tab, width: w as usize, height: h as usize, pixels })
    }

    /// Fills the width of `area`, whose window may have another size now.
    pub fn draw(&self, to: &mut [u32], to_width: usize, area: Rect) {
        let (w, h) = ((area.x1 - area.x0).max(0) as usize, (area.y1 - area.y0).max(0) as usize);
        if w == 0 || area.x0 < 0 || area.y0 < 0 {
            return;
        }
        // Positions in 1/256 of a pixel.
        let step = self.width * 256 / w;
        let at = |i: usize, n: usize| {
            let p = (i * step + step / 2).saturating_sub(128);
            ((p / 256).min(n - 1), (p / 256 + 1).min(n - 1), (p % 256) as u32)
        };
        let mix = |a: u32, b: u32, k: u32| {
            let part = |m: u32| ((a & m) as u64 * u64::from(256 - k) + (b & m) as u64 * u64::from(k)) >> 8;
            (part(0xFF_00FF) as u32 & 0xFF_00FF) | (part(0x00_FF00) as u32 & 0x00_FF00)
        };
        for y in 0..h {
            let start = (area.y0 as usize + y) * to_width + area.x0 as usize;
            let Some(row) = to.get_mut(start..start + w) else { return };
            if (y * step) / 256 >= self.height {
                row.fill(0xFF_FFFF);
                continue;
            }
            let (y0, y1, fy) = at(y, self.height);
            let (a, b) = (&self.pixels[y0 * self.width..], &self.pixels[y1 * self.width..]);
            for (x, p) in row.iter_mut().enumerate() {
                let (x0, x1, fx) = at(x, self.width);
                *p = mix(mix(a[x0], a[x1], fx), mix(b[x0], b[x1], fx), fy);
            }
        }
    }
}

/// The two forms of `Frozen::done`: by scripts, and by pages without any.
const SCRIPTED: u8 = 1;
const PLAIN: u8 = 2;

pub fn from_script(text: &str) -> Blob {
    Blob([&[SCRIPTED], text.as_bytes()].concat())
}

pub fn for_script(b: &Blob) -> Option<String> {
    let (kind, rest) = b.0.split_first()?;
    (*kind == SCRIPTED).then(|| String::from_utf8_lossy(rest).into_owned())
}

pub fn from_state(state: &State, doc: &Document) -> Blob {
    let mut out = vec![PLAIN];
    for (node, tag, name, value) in state.edits(doc) {
        node.put(&mut out);
        tag.put(&mut out);
        name.put(&mut out);
        value.put(&mut out);
    }
    Blob(out)
}

pub fn to_state(b: &Blob, state: &mut State, doc: &Document) {
    let Some((&PLAIN, rest)) = b.0.split_first() else { return };
    let (mut i, mut all) = (In(rest), Vec::new());
    while let (Some(node), Some(tag), Some(name), Some(value)) =
        (u32::take(&mut i), String::take(&mut i), String::take(&mut i), Wire::take(&mut i))
    {
        all.push((node, tag, name, value));
    }
    state.redo(doc, all);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastshark_engine::html;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("url")
    }

    #[test]
    fn films() {
        let to = |s: &str, t: f32| address(&url(s), t).map(String::from);
        let is = |s: &str| Some(s.to_string());
        assert_eq!(to("https://www.youtube.com/watch?v=ab", 83.7), is("https://www.youtube.com/watch?v=ab&t=83s"));
        assert_eq!(
            to("https://www.youtube.com/watch?t=5s&v=ab&list=x", 9.0),
            is("https://www.youtube.com/watch?v=ab&list=x&t=9s")
        );
        assert_eq!(to("https://youtu.be/ab", 60.0), is("https://youtu.be/ab?t=60s"));
        for (s, t) in [
            ("https://www.youtube.com/shorts/ab", 9.0),
            ("https://notyoutube.com/watch?v=ab", 9.0),
            ("https://www.youtube.com/watch?v=ab", 0.0),
            ("https://www.youtube.com/watch?v=ab", f32::NAN),
            ("https://www.youtube.com/watch?v=ab", f32::INFINITY),
        ] {
            assert_eq!(to(s, t), None);
        }
    }

    /// The process of a page can send anything.
    #[test]
    fn nonsense() {
        let u = url("https://a.hu/x");
        let f = |width, height, n| Frozen { width, height, pixels: Blob(vec![9; n]), film: 0.0, done: Blob::default() };
        for (w, h, n) in [(0, 0, 0), (4, 4, 63), (4, 4, 65), (u32::MAX, u32::MAX, 4), (1 << 16, 1 << 16, 0)] {
            assert!(pack(1, &u, &f(w, h, n)).is_none());
        }
        let much = Frozen { done: Blob(vec![1; MAX_KEPT + 1]), ..f(40, 40, 6400) };
        assert!(pack(1, &u, &much).is_some_and(|k| k.done.0.is_empty()));
    }

    #[test]
    fn only_the_same_origin_gets_it_back() {
        let f = Frozen { width: 40, height: 40, pixels: Blob(vec![9; 6400]), film: 0.0, done: from_script("x") };
        let k = pack(7, &url("https://a.hu/x"), &f).expect("kept");
        assert_eq!(for_script(&k.done(7, &url("https://a.hu/y"))).as_deref(), Some("x"));
        for (d, u) in [(8, "https://a.hu/x"), (7, "https://b.a.hu/x"), (7, "http://a.hu/x"), (7, "https://b.hu/x")] {
            assert!(k.done(d, &url(u)).0.is_empty());
        }
    }

    #[test]
    fn forms_come_back() {
        let doc = html::parse(
            "<input id=a><input id=p type=password><input id=c type=checkbox><input id=k autocomplete=cc-number>",
        );
        let id = |s: &str| doc.by_id(s).expect("id");
        let mut s = State::default();
        for n in ["a", "p", "k"] {
            s.set(id(n), "value", Some("titok".into()));
        }
        s.set(id("c"), "checked", Some(String::new()));
        let b = from_state(&s, &doc);
        let mut new = State::default();
        to_state(&b, &mut new, &doc);
        assert_eq!((new.value(&doc, id("a")), new.attr(&doc, id("c"), "checked")), ("titok".into(), Some("")));
        assert_eq!((new.value(&doc, id("p")), new.value(&doc, id("k"))), (String::new(), String::new()));
        // Another document, and damaged bytes.
        for n in 0..b.0.len() {
            to_state(&Blob(b.0[..n].to_vec()), &mut State::default(), &html::parse("<p>x"));
        }
    }

    #[test]
    fn stretching() {
        let s = Still { tab: 1, width: 2, height: 2, pixels: vec![0, 0xFF_FFFF, 0, 0xFF_FFFF] };
        let mut to = vec![7; 10 * 12];
        s.draw(&mut to, 10, Rect { x0: 1, y0: 1, x1: 9, y1: 12 });
        assert_eq!((to[11], to[18], to[10], to[19]), (0, 0xFF_FFFF, 7, 7));
        // Below the picture it is white.
        assert_eq!((to[91], to[111]), (0xFF_FFFF, 0xFF_FFFF));
        // The same size changes nothing.
        let mut to = vec![7; 4];
        s.draw(&mut to, 2, Rect { x0: 0, y0: 0, x1: 2, y1: 2 });
        assert_eq!(to, s.pixels);
    }
}
