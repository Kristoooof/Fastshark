//! Pictures that shaders read.

use super::*;

impl Machine {
    pub(super) fn bind_texture(&mut self, target: u32, id: Id) -> Done {
        let n = self.texture_place(target)?;
        let mut name = 0;
        if id != 0 {
            let t = self.texture_mut(id).ok_or(OPERATION)?;
            if t.target != 0 && t.target != target {
                return Err(OPERATION);
            }
            t.target = target;
            name = t.name;
        }
        self.gl.bind_texture(target, name);
        self.units[self.unit][n] = id;
        Ok(())
    }

    /// Whether a texture or a sampler has such a setting, and such a value.
    pub(super) fn is_setting(&self, what: u32, v: i32, is_sampler: bool) -> Done {
        let v = v as u32;
        let values: &[u32] = match what {
            0x2801 => &[0x2600, 0x2601, 0x2700, 0x2701, 0x2702, 0x2703],
            0x2800 => &[0x2600, 0x2601],
            0x2802 | 0x2803 => &[0x2901, 0x812F, 0x8370],
            0x84FE if self.has_slanted => return Ok(()),
            0x8072 if self.second => &[0x2901, 0x812F, 0x8370],
            0x884C if self.second => &[0, 0x884E],
            0x884D if self.second => &[0x0200, 0x0201, 0x0202, 0x0203, 0x0204, 0x0205, 0x0206, 0x0207],
            0x813A | 0x813B if self.second => return Ok(()),
            0x813C | 0x813D if self.second && !is_sampler => {
                return if (v as i32) < 0 { Err(VALUE) } else { Ok(()) };
            }
            0x82DF if self.second && !is_sampler => return Ok(()),
            _ => return Err(ENUM),
        };
        if v == 0 || values.contains(&v) { Ok(()) } else { Err(ENUM) }
    }

    pub(super) fn tex_parameter(&mut self, target: u32, what: u32, v: f64) -> Done {
        let id = self.texture_at(target)?;
        self.is_setting(what, v as i32, false)?;
        if what == 0x82DF || v as i32 == 0 && matches!(what, 0x2800..=0x2803 | 0x8072) {
            return Err(ENUM);
        }
        let t = self.texture_mut(id).ok_or(OPERATION)?;
        match what {
            0x2801 => t.smaller = v as i32,
            0x2802 => t.wraps[0] = v as i32,
            0x2803 => t.wraps[1] = v as i32,
            _ => {}
        }
        match what {
            0x813A | 0x813B => self.gl.tex_parameter_f(target, what, v as f32),
            0x84FE if v < 1.0 => return Err(VALUE),
            0x84FE => self.gl.tex_parameter_f(target, what, v as f32),
            _ => self.gl.tex_parameter_i(target, what, v as i32),
        }
        Ok(())
    }

    pub(super) fn pixel_store(&mut self, what: u32, v: i32) -> Done {
        let n = usize::try_from(v).map_err(|_| VALUE)?;
        match what {
            0x9240 => self.flip = v != 0,
            0x9241 => self.premultiply = v != 0,
            0x9243 => {}
            0x0CF5 | 0x0D05 => {
                if ![1, 2, 4, 8].contains(&v) {
                    return Err(VALUE);
                }
                if what == 0x0CF5 { self.store.align = n } else { self.pack.align = n }
            }
            _ if !self.second => return Err(ENUM),
            0x0CF2 => self.store.row = n,
            0x806E => self.store.image = n,
            0x0CF4 => self.store.skip_pixels = n,
            0x0CF3 => self.store.skip_rows = n,
            0x806D => self.store.skip_images = n,
            0x0D02 => self.pack.row = n,
            0x0D04 => self.pack.skip_pixels = n,
            0x0D03 => self.pack.skip_rows = n,
            _ => return Err(ENUM),
        }
        if !matches!(what, 0x9240..=0x9243) {
            self.gl.pixel_store(what, v);
        }
        Ok(())
    }

    /// Hands bytes to the driver, whole pictures or parts.
    pub(super) fn send(&self, a: &Area, kept: &Kept, new: bool, i: &Incoming) -> Done {
        let gl = &self.gl;
        let size = a.size.map(|v| v as usize);
        let count = size.iter().product::<usize>();
        let store = Store { image: if a.deep { self.store.image } else { 0 }, ..self.store };
        let store = if a.deep { store } else { Store { skip_images: 0, ..store } };
        let go = |format, kind, from: Bytes, bytes| {
            if new {
                gl.tex_image(a, kept.inner, format, kind, from, bytes);
            } else {
                gl.tex_part(a, format, kind, from, bytes);
            }
        };
        let unbound = |f: &dyn Fn()| {
            if self.bound(UNPACK) != 0 {
                gl.bind_buffer(UNPACK, 0);
            }
            self.set_unpack(&Store::TIGHT);
            f();
            self.set_unpack(&self.store);
            if self.bound(UNPACK) != 0 {
                gl.bind_buffer(UNPACK, self.bound_name(UNPACK));
            }
        };
        let kind = formats::half(i.kind);
        // What the driver calls the same.
        let format = match i.format {
            0x1906 | 0x1909 => 0x1903,
            0x190A => 0x8227,
            0x8C40 => 0x1907,
            0x8C42 => 0x1908,
            f => f,
        };
        let (pixel, _) = formats::pixel(i.format, i.kind).ok_or(ENUM)?;
        if i.is_picture {
            if i.data.len() < count * 4 {
                return Err(VALUE);
            }
            let is_whole = matches!(formats::sort(kept.inner), Sort::Int | Sort::Uint);
            let format = if is_whole { 0x8D99 } else { 0x1908 };
            unbound(&|| go(format, 0x1401, Bytes::Here(i.data), count * 4));
            return Ok(());
        }
        if let Some(at) = i.offset {
            let room = self.buffer(self.bound(UNPACK)).ok_or(OPERATION)?.size.get();
            let needed = store.needed(size, pixel).ok_or(OPERATION)?;
            let step = formats::pixel(i.format, i.kind).ok_or(ENUM)?.1;
            if self.flip || self.premultiply || !at.is_multiple_of(step) {
                return Err(OPERATION);
            }
            if at.checked_add(needed).is_none_or(|e| e > room) {
                return Err(OPERATION);
            }
            go(format, kind, Bytes::Offset(at), 0);
            return Ok(());
        }
        let needed = store.needed(size, pixel).ok_or(OPERATION)?;
        if i.data.len() < needed {
            return Err(OPERATION);
        }
        if self.flip || self.premultiply {
            let bytes = formats::prepared(i.data, &store, size, (i.format, i.kind), self.flip, self.premultiply);
            let bytes = bytes.ok_or(OPERATION)?;
            unbound(&|| go(format, kind, Bytes::Here(&bytes), bytes.len()));
        } else {
            go(format, kind, Bytes::Here(i.data), needed);
        }
        Ok(())
    }

    /// Fills a new picture with zeros, as nobody may see what was there.
    pub(super) fn empty(&self, a: &Area, k: &Kept, new: bool) {
        let size = a.size.map(|v| v as usize);
        let pixel = formats::pixel(k.format, k.kind).map_or(16, |p| p.0);
        let gl = &self.gl;
        gl.bind_buffer(UNPACK, 0);
        self.set_unpack(&Store::TIGHT);
        if new {
            gl.tex_image(a, k.inner, k.format, k.kind, Bytes::Nothing, 0);
        }
        // Some rows at once, so that it never takes much memory.
        let line = size[0] * pixel;
        let rows = ((8 << 20) / line.max(1)).clamp(1, size[1].max(1));
        let zeros = vec![0; line * rows];
        for z in 0..a.size[2] {
            for y in (0..a.size[1]).step_by(rows) {
                let h = (a.size[1] - y).min(rows as i32);
                let part = Area { at: [0, y, z], size: [a.size[0], h, 1], ..*a };
                gl.tex_part(&part, k.format, k.kind, Bytes::Here(&zeros), line * h as usize);
            }
        }
        self.set_unpack(&self.store);
        gl.bind_buffer(UNPACK, self.bound_name(UNPACK));
    }

    /// `(target, level, inner format, w, h, d, border, format, kind, what)`
    /// where the last one says: 0 nothing, 1 bytes, 2 a place in a buffer,
    /// which follows, 3 a picture.
    pub(super) fn tex_image(&mut self, n: &[f64], data: &[u8]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1.0, 1e9) as i32);
        let (target, level, size, what) = (u(0), s(1), [s(3), s(4), s(5)], u(9));
        let deep = matches!(target, DEEP | LAYERS);
        if target == CUBE {
            return Err(ENUM);
        }
        let id = self.texture_at(target)?;
        let kept = formats::kept(u(2), u(7), u(8), self.second, &self.extra)?;
        self.fits(target, level, size)?;
        if s(6) != 0 {
            return Err(VALUE);
        }
        if deep && kept.swizzle.is_none() && matches!(kept.format, 0x1902 | 0x84F9) && target == DEEP
            || !self.second && level > 0 && matches!(kept.format, 0x1902 | 0x84F9)
        {
            return Err(OPERATION);
        }
        if self.texture(id).is_none_or(|t| t.is_fixed) {
            return Err(OPERATION);
        }
        let a = Area { target, level, at: [0; 3], size, deep };
        let offset = if what == 2 { Some(n.get(10).copied().unwrap_or(-1.0)) } else { None };
        if offset.is_some_and(|o| o < 0.0) {
            return Err(VALUE);
        }
        if (what == 2) != (self.bound(UNPACK) != 0) && what != 0 {
            return Err(OPERATION);
        }
        self.note_driver();
        if what == 0 {
            self.empty(&a, &kept, true);
        } else {
            let offset = offset.map(|o| o as usize);
            let i = Incoming { format: u(7), kind: u(8), data, offset, is_picture: what == 3 };
            self.send(&a, &kept, true, &i)?;
        }
        self.has_level(id, &a, kept);
        let wrong = self.drivers_errors();
        match wrong.first() {
            Some(e) => Err(*e),
            None => Ok(()),
        }
    }

    /// Whether a picture may have such a size at a level.
    pub(super) fn fits(&self, target: u32, level: i32, size: [i32; 3]) -> Done {
        let most = self.side_limit(target);
        if !(0..=14).contains(&level) || size.iter().zip(most).any(|(s, m)| *s < 0 || *s > (m >> level).max(1)) {
            return Err(VALUE);
        }
        if is_side(target) && size[0] != size[1] {
            return Err(VALUE);
        }
        let is_even = |v: i32| v & (v - 1) == 0;
        if !self.second && level > 0 && !(is_even(size[0]) && is_even(size[1])) {
            return Err(VALUE);
        }
        Ok(())
    }

    pub(super) fn has_level(&mut self, id: Id, a: &Area, kept: Kept) {
        if let Some(t) = self.texture_mut(id) {
            t.levels.insert((a.target, a.level), Level { size: a.size, kept, samples: 0 });
        }
        let s = kept.swizzle.unwrap_or([0x1903, 0x1904, 0x1905, 0x1906]);
        let target = if is_side(a.target) { CUBE } else { a.target };
        for (i, v) in s.into_iter().enumerate() {
            self.gl.tex_parameter_i(target, 0x8E42 + i as u32, v as i32);
        }
        self.epoch += 1;
    }

    /// `(target, level, x, y, z, w, h, d, format, kind, what, place)`
    pub(super) fn tex_part(&mut self, n: &[f64], data: &[u8]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1.0, 1e9) as i32);
        let (target, level, at, size) = (u(0), s(1), [s(2), s(3), s(4)], [s(5), s(6), s(7)]);
        if target == CUBE {
            return Err(ENUM);
        }
        let t = self.texture(self.texture_at(target)?).ok_or(OPERATION)?;
        let l = *t.levels.get(&(target, level)).ok_or(OPERATION)?;
        if (0..3).any(|i| at[i] < 0 || size[i] < 0 || at[i] + size[i] > l.size[i].max(1)) {
            return Err(VALUE);
        }
        formats::pixel(u(8), u(9)).ok_or(ENUM)?;
        if !formats::takes(&l.kept, u(8), u(9)) {
            return Err(OPERATION);
        }
        let what = u(10);
        if (what == 2) != (self.bound(UNPACK) != 0) {
            return Err(OPERATION);
        }
        let offset = if what == 2 {
            Some(usize::try_from(n.get(11).map_or(-1, |v| *v as i64)).map_err(|_| VALUE)?)
        } else {
            None
        };
        let a = Area { target, level, at, size, deep: matches!(target, DEEP | LAYERS) };
        if size.contains(&0) {
            return Ok(());
        }
        self.send(&a, &l.kept, false, &Incoming { format: u(8), kind: u(9), data, offset, is_picture: what == 3 })
    }

    /// `(target, levels, format, w, h, d)`
    pub(super) fn tex_storage(&mut self, n: &[f64]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1.0, 1e9) as i32);
        let (target, levels, size) = (u(0), s(1), [s(3), s(4), s(5)]);
        if is_side(target) {
            return Err(ENUM);
        }
        let id = self.texture_at(target)?;
        let deep = matches!(target, DEEP | LAYERS);
        if size.iter().any(|v| *v < 1) || levels < 1 {
            return Err(VALUE);
        }
        self.fits(target, 0, size)?;
        if target == CUBE && size[0] != size[1] {
            return Err(VALUE);
        }
        let block = formats::block(u(2), &self.extra);
        let kept = match block {
            Some(_) => Kept { inner: u(2), said: u(2), format: u(2), kind: 0, swizzle: None },
            None => formats::stored(u(2)).ok_or(ENUM)?,
        };
        let longest = size[0].max(size[1]).max(if target == DEEP { size[2] } else { 1 });
        if levels > 32 - longest.leading_zeros() as i32 || self.texture(id).is_none_or(|t| t.is_fixed) {
            return Err(OPERATION);
        }
        self.note_driver();
        if deep {
            self.gl.storage_3d(target, levels, u(2), size[0], size[1], size[2]);
        } else {
            self.gl.storage_2d(target, levels, u(2), size[0], size[1]);
        }
        if let Some(e) = self.drivers_errors().first() {
            return Err(*e);
        }
        if let Some(t) = self.texture_mut(id) {
            t.levels.clear();
        }
        let sides = if target == CUBE { 0x8515..0x851B } else { target..target + 1 };
        for level in 0..levels {
            let d = if target == DEEP { (size[2] >> level).max(1) } else { size[2] };
            let size = [(size[0] >> level).max(1), (size[1] >> level).max(1), d];
            for side in sides.clone() {
                let a = Area { target: side, level, at: [0; 3], size, deep };
                match block {
                    Some(b) => self.empty_blocks(&a, u(2), b),
                    None => self.empty(&a, &kept, false),
                }
                self.has_level(id, &a, kept);
            }
        }
        if let Some(t) = self.texture_mut(id) {
            t.is_fixed = true;
        }
        Ok(())
    }

    pub(super) fn empty_blocks(&self, a: &Area, format: u32, block: usize) {
        let count = blocks(a.size) * block;
        self.gl.bind_buffer(UNPACK, 0);
        self.gl.compressed_part(a, format, Bytes::Here(&vec![0; count]), count);
        self.gl.bind_buffer(UNPACK, self.bound_name(UNPACK));
    }

    /// `(target, level, format, w, h, d, what, place, count)`, or for a part
    /// `(target, level, x, y, z, w, h, d, format, what, place, count)`.
    pub(super) fn compressed(&mut self, n: &[f64], data: &[u8], part: bool) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1.0, 1e9) as i32);
        let (target, level) = (u(0), s(1));
        let (format, at, k) = if part { (u(8), [s(2), s(3), s(4)], 5) } else { (u(2), [0; 3], 3) };
        let (size, k) = ([s(k), s(k + 1), s(k + 2)], k + 3 + usize::from(part));
        let block = formats::block(format, &self.extra).ok_or(ENUM)?;
        if target == CUBE {
            return Err(ENUM);
        }
        let id = self.texture_at(target)?;
        self.fits(target, level, size)?;
        if target == DEEP {
            return Err(OPERATION);
        }
        let bytes = blocks(size) * block;
        let from = if u(k) == 2 {
            let (at, count) = (s(k + 1), s(k + 2));
            let room = self.buffer(self.bound(UNPACK)).ok_or(OPERATION)?.size.get();
            if at < 0 || count < 0 || at as usize + count as usize > room {
                return Err(OPERATION);
            }
            (count as usize, Bytes::Offset(at as usize))
        } else {
            if self.bound(UNPACK) != 0 {
                return Err(OPERATION);
            }
            (data.len(), Bytes::Here(data))
        };
        if from.0 != bytes {
            return Err(VALUE);
        }
        let deep = target == LAYERS;
        let a = Area { target, level, at, size, deep };
        let t = self.texture(id).ok_or(OPERATION)?;
        if part {
            let l = t.levels.get(&(target, level)).ok_or(OPERATION)?;
            if l.kept.inner != format {
                return Err(OPERATION);
            }
            if (0..3).any(|i| at[i] < 0 || at[i] + size[i] > l.size[i]) {
                return Err(VALUE);
            }
            let is_whole = |i: usize| at[i] % 4 == 0 && (size[i] % 4 == 0 || at[i] + size[i] == l.size[i]);
            if !is_whole(0) || !is_whole(1) {
                return Err(OPERATION);
            }
            self.gl.compressed_part(&a, format, from.1, bytes);
            return Ok(());
        }
        if t.is_fixed || level == 0 && (size[0] % 4 != 0 || size[1] % 4 != 0) {
            return Err(OPERATION);
        }
        self.note_driver();
        self.gl.compressed_image(&a, format, from.1, bytes);
        if let Some(e) = self.drivers_errors().first() {
            return Err(*e);
        }
        self.has_level(id, &a, Kept { inner: format, said: format, format, kind: 0, swizzle: None });
        Ok(())
    }

    /// `(target, level, format, x, y, w, h, border)`
    pub(super) fn copy_image(&mut self, n: &[f64]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1e9, 1e9) as i32);
        let (target, level, size) = (u(0), s(1), [s(5), s(6), 1]);
        if !(target == FLAT || is_side(target)) {
            return Err(ENUM);
        }
        let id = self.texture_at(target)?;
        self.fits(target, level, size)?;
        if s(7) != 0 {
            return Err(VALUE);
        }
        self.touch();
        let (_, _, from, samples) = self.read_source()?;
        // Without a size it becomes what the source has.
        let kept = match u(2) {
            f @ (0x1906..=0x190A) => {
                let has = formats::channels(from.format).unwrap_or(0);
                let has_alpha = has == 4;
                let fits = match f {
                    0x1906 | 0x1908 | 0x190A => has_alpha,
                    0x1907 => has >= 3,
                    _ => true,
                };
                if !fits || matches!(formats::sort(from.inner), Sort::Int | Sort::Uint) {
                    return Err(OPERATION);
                }
                let kind = if formats::sort(from.inner) == Sort::Float { 0x1406 } else { 0x1401 };
                let any = Extra { float: true, half: true, ..self.extra };
                formats::kept(f, f, kind, self.second, &any)?
            }
            f if self.second => formats::stored(f).ok_or(ENUM)?,
            _ => return Err(ENUM),
        };
        if formats::sort(kept.inner) != formats::sort(from.inner) || samples > 0 {
            return Err(OPERATION);
        }
        if self.texture(id).is_none_or(|t| t.is_fixed) {
            return Err(OPERATION);
        }
        let a = Area { target, level, at: [0; 3], size, deep: false };
        self.empty(&a, &kept, true);
        self.has_level(id, &a, kept);
        self.copy_in(&a, [s(3), s(4)], &kept)
    }

    /// `(target, level, dx, dy, dz, x, y, w, h)`
    pub(super) fn copy_part(&mut self, n: &[f64]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1e9, 1e9) as i32);
        let (target, level, at, size) = (u(0), s(1), [s(2), s(3), s(4)], [s(7), s(8), 1]);
        let l =
            *self.texture(self.texture_at(target)?).and_then(|t| t.levels.get(&(target, level))).ok_or(OPERATION)?;
        if (0..3).any(|i| at[i] < 0 || size[i] < 0 || at[i] + size[i] > l.size[i].max(1)) {
            return Err(VALUE);
        }
        self.touch();
        let (_, _, from, samples) = self.read_source()?;
        let is_depth = |k: &Kept| matches!(k.format, 0x1902 | 0x84F9);
        if is_depth(&l.kept) || formats::sort(l.kept.inner) != formats::sort(from.inner) || samples > 0 {
            return Err(OPERATION);
        }
        let deep = matches!(target, DEEP | LAYERS);
        self.copy_in(&Area { target, level, at, size, deep }, [s(5), s(6)], &l.kept)
    }

    /// Copies from the framebuffer, but never from outside of it.
    pub(super) fn copy_in(&mut self, a: &Area, [x, y]: [i32; 2], kept: &Kept) -> Done {
        let (w, h, ..) = self.read_source()?;
        let (left, top) = ((-x).max(0), (-y).max(0));
        let (cw, ch) = ((w - x).min(a.size[0]) - left, (h - y).min(a.size[1]) - top);
        if cw <= 0 || ch <= 0 {
            return Ok(());
        }
        self.settle_screen();
        let ([dx, dy, dz], x, y) = (a.at, x + left, y + top);
        if kept.said == 0x1906 || kept.said == 0x190A {
            // There is no way to copy into those but by hand.
            let mut out = vec![0; cw as usize * ch as usize * 4];
            let count = out.len();
            self.set_pack(&Store::TIGHT);
            self.gl.bind_buffer(PACK, 0);
            self.gl.read_pixels([x, y, cw, ch], 0x1908, 0x1401, &mut out, count);
            self.set_pack(&self.pack);
            self.gl.bind_buffer(PACK, self.bound_name(PACK));
            let two = kept.said == 0x190A;
            let bytes: Vec<u8> =
                out.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[3]].into_iter().skip(usize::from(!two))).collect();
            let part = Area { at: [dx + left, dy + top, dz], size: [cw, ch, 1], ..*a };
            self.gl.bind_buffer(UNPACK, 0);
            self.set_unpack(&Store::TIGHT);
            self.gl.tex_part(&part, if two { 0x8227 } else { 0x1903 }, 0x1401, Bytes::Here(&bytes), bytes.len());
            self.set_unpack(&self.store);
            self.gl.bind_buffer(UNPACK, self.bound_name(UNPACK));
        } else if a.deep {
            self.gl.copy_3d(a.target, a.level, dx + left, dy + top, dz, x, y, cw, ch);
        } else {
            self.gl.copy_2d(a.target, a.level, dx + left, dy + top, x, y, cw, ch);
        }
        self.bind_frames();
        Ok(())
    }

    pub(super) fn smaller_ones(&mut self, target: u32) -> Done {
        let id = self.texture_at(target)?;
        if is_side(target) {
            return Err(ENUM);
        }
        let second = self.second;
        let t = self.texture(id).ok_or(OPERATION)?;
        let side = if target == CUBE { 0x8515 } else { target };
        let l = *t.levels.get(&(side, 0)).ok_or(OPERATION)?;
        let is_even = |v: i32| v & (v - 1) == 0;
        if !second && !(is_even(l.size[0]) && is_even(l.size[1])) {
            return Err(OPERATION);
        }
        let same = |s: u32| t.levels.get(&(s, 0)).is_some_and(|x| x.size == l.size && x.kept == l.kept);
        if target == CUBE && !(0x8515..0x851B).all(same) || l.size.contains(&0) {
            return Err(OPERATION);
        }
        let is_plain = formats::sort(l.kept.inner) != Sort::Int && formats::sort(l.kept.inner) != Sort::Uint;
        if !is_plain || matches!(l.kept.format, 0x1902 | 0x84F9) || l.kept.kind == 0 {
            return Err(OPERATION);
        }
        self.gl.generate_mipmap(target);
        let sides = if target == CUBE { 0x8515..0x851B } else { target..target + 1 };
        let is_deep = target == DEEP;
        let longest = l.size[0].max(l.size[1]).max(if is_deep { l.size[2] } else { 1 });
        let t = self.texture_mut(id).ok_or(OPERATION)?;
        for level in 1..32 - longest.leading_zeros() as i32 {
            let d = if is_deep { (l.size[2] >> level).max(1) } else { l.size[2] };
            let size = [(l.size[0] >> level).max(1), (l.size[1] >> level).max(1), d];
            for s in sides.clone().filter(|_| !t.is_fixed) {
                t.levels.insert((s, level), Level { size, ..l });
            }
        }
        self.epoch += 1;
        Ok(())
    }
}
