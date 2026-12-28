//! VP9.

use super::{Bits, Form, Form8, Front, Job, Step, pack};

/// A picture that later ones may need.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Kept {
    place: u8,
    width: u32,
    height: u32,
    is_deep: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head {
    pub profile: u32,
    pub show_existing: Option<u32>,
    pub is_key: bool,
    pub show: bool,
    pub resilient: bool,
    pub intra_only: bool,
    pub reset_context: u32,
    pub bit_depth: u32,
    pub shared: (bool, bool),
    pub refresh: u32,
    pub refs: [u32; 3],
    pub sign_bias: [bool; 3],
    pub width: u32,
    pub height: u32,
    pub precise: bool,
    /// As written; 4 if each block has its own.
    pub filter: u32,
    pub refresh_context: bool,
    pub parallel: bool,
    pub context: u32,
    pub level: u32,
    pub sharpness: u32,
    pub deltas: bool,
    pub deltas_new: bool,
    pub base_q: u32,
    pub q: [i32; 3],
    pub segmented: bool,
    pub map_new: bool,
    pub temporal: bool,
    pub tile_columns: u32,
    pub tile_rows: u32,
    /// Bytes of this head and of the packed one behind it.
    pub size: u32,
    pub packed: u32,
}

/// What stays from picture to picture.
#[derive(Clone, Debug)]
struct Lasting {
    ref_deltas: [i32; 4],
    mode_deltas: [i32; 2],
    is_absolute: bool,
    tree: [u8; 7],
    chances: [u8; 3],
    /// For each part: quantizer, filter, reference and skip.
    features: [[Option<i32>; 4]; 8],
}

impl Default for Lasting {
    fn default() -> Lasting {
        Lasting {
            ref_deltas: [1, 0, -1, -1],
            mode_deltas: [0; 2],
            is_absolute: false,
            tree: [255; 7],
            chances: [255; 3],
            features: Default::default(),
        }
    }
}

#[derive(Default)]
pub struct Vp9 {
    kept: [Option<Kept>; 8],
    lasting: Lasting,
    color: (u32, (bool, bool)),
    form: Option<Form>,
    /// Size of the last picture, and whether it was shown and had others.
    last: Option<(u32, u32, bool, bool)>,
    count: u32,
}

fn signed(b: &mut Bits, n: u32) -> Result<i32, String> {
    let v = b.n(n)? as i32;
    Ok(if b.bit()? { -v } else { v })
}

/// The pictures in a sample: there may be some that are not shown.
fn pieces(b: &[u8]) -> Vec<&[u8]> {
    if let Some(mark) = b.last().filter(|m| *m & 0xE0 == 0xC0) {
        let (count, bytes) = (usize::from(mark & 7) + 1, usize::from(mark >> 3 & 3) + 1);
        let size = 2 + count * bytes;
        if b.len() >= size && b[b.len() - size] == *mark {
            let list = &b[b.len() - size + 1..b.len() - 1];
            let mut rest = &b[..b.len() - size];
            let mut out = Vec::new();
            for n in list.chunks(bytes) {
                let n = n.iter().rev().fold(0, |v, b| v << 8 | usize::from(*b));
                let Some((one, tail)) = rest.split_at_checked(n) else { break };
                if n > 0 {
                    out.push(one);
                }
                rest = tail;
            }
            return out;
        }
    }
    vec![b]
}

impl Vp9 {
    fn color(&mut self, b: &mut Bits, profile: u32) -> Result<(), String> {
        let depth = if profile >= 2 { if b.bit()? { 12 } else { 10 } } else { 8 };
        let space = b.n(3)?;
        let shared = if space != 7 {
            b.bit()?;
            if profile & 1 == 1 {
                let s = (b.bit()?, b.bit()?);
                b.bit()?;
                s
            } else {
                (true, true)
            }
        } else {
            if profile & 1 == 1 {
                b.bit()?;
            }
            (false, false)
        };
        self.color = (depth, shared);
        Ok(())
    }

    fn head(&mut self, b: &mut Bits) -> Result<Head, String> {
        let mut h = Head::default();
        if b.n(2)? != 2 {
            return Err("nem VP9".into());
        }
        h.profile = b.n(1)? | b.n(1)? << 1;
        if h.profile == 3 && b.bit()? {
            return Err("ismeretlen VP9".into());
        }
        if b.bit()? {
            h.show_existing = Some(b.n(3)?);
            return Ok(h);
        }
        h.is_key = !b.bit()?;
        h.show = b.bit()?;
        h.resilient = b.bit()?;
        let sync = |b: &mut Bits| if b.n(24)? == 0x49_83_42 { Ok(()) } else { Err(String::from("hibás VP9")) };
        let size = |b: &mut Bits| Ok::<_, String>((b.n(16)? + 1, b.n(16)? + 1));
        let shown = |b: &mut Bits| if b.bit()? { b.n(32).map(drop) } else { Ok(()) };
        if h.is_key {
            sync(b)?;
            self.color(b, h.profile)?;
            h.refresh = 0xFF;
            (h.width, h.height) = size(b)?;
            shown(b)?;
        } else {
            h.intra_only = !h.show && b.bit()?;
            h.reset_context = if h.resilient { 0 } else { b.n(2)? };
            if h.intra_only {
                sync(b)?;
                if h.profile > 0 {
                    self.color(b, h.profile)?;
                } else {
                    self.color = (8, (true, true));
                }
                h.refresh = b.n(8)?;
                (h.width, h.height) = size(b)?;
                shown(b)?;
            } else {
                h.refresh = b.n(8)?;
                for i in 0..3 {
                    h.refs[i] = b.n(3)?;
                    h.sign_bias[i] = b.bit()?;
                }
                let mut found = None;
                for r in h.refs {
                    if b.bit()? {
                        found = Some(self.kept[r as usize].ok_or("hiányzó VP9-kép")?);
                        break;
                    }
                }
                (h.width, h.height) = match found {
                    Some(k) => (k.width, k.height),
                    None => size(b)?,
                };
                shown(b)?;
                h.precise = b.bit()?;
                h.filter = if b.bit()? { 4 } else { b.n(2)? };
            }
        }
        (h.bit_depth, h.shared) = self.color;
        if h.resilient {
            h.parallel = true;
        } else {
            h.refresh_context = b.bit()?;
            h.parallel = b.bit()?;
        }
        h.context = b.n(2)?;
        if h.is_key || h.intra_only || h.resilient {
            self.lasting = Lasting::default();
        }
        h.level = b.n(6)?;
        h.sharpness = b.n(3)?;
        h.deltas = b.bit()?;
        if h.deltas {
            h.deltas_new = b.bit()?;
            if h.deltas_new {
                let l = &mut self.lasting;
                for d in l.ref_deltas.iter_mut().chain(&mut l.mode_deltas) {
                    if b.bit()? {
                        *d = signed(b, 6)?;
                    }
                }
            }
        }
        h.base_q = b.n(8)?;
        for q in &mut h.q {
            *q = if b.bit()? { signed(b, 4)? } else { 0 };
        }
        h.segmented = b.bit()?;
        if h.segmented {
            let l = &mut self.lasting;
            h.map_new = b.bit()?;
            if h.map_new {
                for p in &mut l.tree {
                    *p = if b.bit()? { b.n(8)? as u8 } else { 255 };
                }
                h.temporal = b.bit()?;
                for p in &mut l.chances {
                    *p = if h.temporal && b.bit()? { b.n(8)? as u8 } else { 255 };
                }
            }
            if b.bit()? {
                l.is_absolute = b.bit()?;
                for f in
                    l.features.iter_mut().flat_map(|f| f.iter_mut().zip([(8, true), (6, true), (2, false), (0, false)]))
                {
                    let (to, (n, has_sign)) = f;
                    *to = if b.bit()? { Some(if has_sign { signed(b, n)? } else { b.n(n)? as i32 }) } else { None };
                }
            }
        }
        let blocks = h.width.div_ceil(64);
        let mut least = 0;
        while 64 << least < blocks {
            least += 1;
        }
        let mut most = 1;
        while blocks >> most >= 4 {
            most += 1;
        }
        h.tile_columns = least;
        while h.tile_columns < most - 1 && b.bit()? {
            h.tile_columns += 1;
        }
        h.tile_rows = if b.bit()? { 1 + b.n(1)? } else { 0 };
        h.packed = b.n(16)?;
        b.align();
        h.size = (b.place() / 8) as u32;
        if h.packed == 0 {
            return Err("hibás VP9".into());
        }
        Ok(h)
    }

    fn free_place(&self) -> u8 {
        (0..=255).find(|p| !self.kept.iter().flatten().any(|k| k.place == *p)).unwrap_or(0)
    }

    /// `DXVA_PicParams_VP9`
    fn about(&mut self, h: &Head, target: u8) -> Vec<u8> {
        let l = &self.lasting;
        let mut f = Form8::default();
        let on = u32::from;
        f.u8(target).u8(h.profile as u8);
        f.u16(pack(&[
            (on(!h.is_key), 1),
            (on(h.show), 1),
            (on(h.resilient), 1),
            (on(h.shared.0), 1),
            (on(h.shared.1), 1),
            (0, 1),
            (on(h.refresh_context), 1),
            (on(h.parallel), 1),
            (on(h.intra_only), 1),
            (h.context, 2),
            (h.reset_context, 2),
            (on(h.precise), 1),
        ]));
        f.u32(h.width).u32(h.height);
        f.u8(h.bit_depth as u8 - 8).u8(h.bit_depth as u8 - 8);
        // The usual one is 0 here, the soft one 1.
        f.u8([1, 0, 2, 3, 4][h.filter as usize]).u8(0);
        let place = |k: &Option<Kept>| k.map_or(0xFF, |k| k.place);
        self.kept.iter().for_each(|k| {
            f.u8(place(k));
        });
        self.kept.iter().for_each(|k| {
            f.u32(k.map_or(0, |k| k.width));
        });
        self.kept.iter().for_each(|k| {
            f.u32(k.map_or(0, |k| k.height));
        });
        let is_alone = h.is_key || h.intra_only;
        h.refs.iter().for_each(|r| {
            f.u8(if is_alone { 0xFF } else { place(&self.kept[*r as usize]) });
        });
        f.u8(0);
        h.sign_bias.iter().for_each(|s| {
            f.u8(u8::from(*s));
        });
        f.u8(h.level as u8).u8(h.sharpness as u8);
        let follows = self.last.is_some_and(|(w, hh, shown, had)| (w, hh) == (h.width, h.height) && shown && had);
        f.u8(pack(&[(on(h.deltas), 1), (on(h.deltas_new), 1), (on(follows && !h.resilient), 1)]) as u8);
        l.ref_deltas.iter().chain(&l.mode_deltas).for_each(|d| {
            f.i8(*d);
        });
        f.i16(h.base_q as i32);
        h.q.iter().for_each(|q| {
            f.i8(*q);
        });
        // The parts of a picture.
        f.u8(pack(&[(on(h.segmented), 1), (on(h.map_new), 1), (on(h.temporal), 1), (on(l.is_absolute), 1)]) as u8);
        f.all(&l.tree).all(&l.chances);
        l.features.iter().flatten().for_each(|v| {
            f.i16(v.unwrap_or(0));
        });
        for p in &l.features {
            f.u8(pack(&p.map(|v| (on(v.is_some()), 1))) as u8);
        }
        f.u8(h.tile_columns as u8).u8(h.tile_rows as u8);
        f.u16(h.size).u16(h.packed).u16(0);
        self.count += 1;
        f.u32(0).u32(self.count);
        f.0
    }

    fn picture(&mut self, pts: i64, data: &[u8], out: &mut Vec<Step>) -> Result<(), String> {
        let h = self.head(&mut Bits::new(data))?;
        if let Some(i) = h.show_existing {
            let k = self.kept[i as usize].ok_or("hiányzó VP9-kép")?;
            out.push(Step::Show { place: k.place, pts, seen: [0, 0, k.width, k.height] });
            return Ok(());
        }
        if h.shared != (true, true) || h.bit_depth > 10 {
            return Err("ritka VP9".into());
        }
        let is_deep = h.bit_depth == 10;
        let form = Form { width: h.width, height: h.height, places: 9, is_deep };
        if self.form != Some(form) {
            // Others could still be needed, which have the old size.
            if !(h.is_key || h.intra_only && h.refresh == 0xFF) {
                return Err("a kép mérete menet közben változik".into());
            }
            self.kept = [None; 8];
            self.form = Some(form);
            out.push(Step::Form(form));
        }
        let target = self.free_place();
        let is_alone = h.is_key || h.intra_only;
        let from = if is_alone {
            Vec::new()
        } else {
            let one = |r: &u32| self.kept[*r as usize].map(|k| k.place).ok_or("hiányzó VP9-kép");
            h.refs.iter().map(one).collect::<Result<_, _>>()?
        };
        let about = self.about(&h, target);
        let mut parts = Form8::default();
        parts.u32(0).u32(data.len() as u32).u16(0);
        out.push(Step::Decode(Box::new(Job {
            target,
            from,
            about,
            weights: None,
            parts: parts.0,
            data: data.to_vec(),
        })));
        let new = Kept { place: target, width: h.width, height: h.height, is_deep };
        for (i, k) in self.kept.iter_mut().enumerate() {
            if h.refresh >> i & 1 == 1 {
                *k = Some(new);
            }
        }
        self.last = Some((h.width, h.height, h.show, !h.intra_only));
        if h.show {
            out.push(Step::Show { place: target, pts, seen: [0, 0, h.width, h.height] });
        }
        Ok(())
    }
}

impl Front for Vp9 {
    fn feed(&mut self, pts: i64, sample: &[u8]) -> Result<Vec<Step>, String> {
        let mut out = Vec::new();
        for p in pieces(sample) {
            self.picture(pts, p, &mut out)?;
        }
        Ok(out)
    }

    fn reset(&mut self) {
        // The places stay as large as they are.
        let (form, count) = (self.form, self.count);
        *self = Vp9 { form, count, ..Vp9::default() };
    }
}
