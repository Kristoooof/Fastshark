//! Where the results go.

use super::*;

impl Machine {
    pub(super) fn renderbuffer_storage(&mut self, samples: i32, format: u32, w: i32, h: i32) -> Done {
        let k = formats::drawable(format, self.second, &self.extra).ok_or(ENUM)?;
        if w < 0 || h < 0 || w > self.limits.renderbuffer || h > self.limits.renderbuffer || samples < 0 {
            return Err(VALUE);
        }
        if self.renderbuffer == 0 {
            return Err(OPERATION);
        }
        let is_whole = matches!(formats::sort(k.inner), Sort::Int | Sort::Uint);
        if samples > self.limits.samples || is_whole && samples > 0 {
            return Err(OPERATION);
        }
        self.note_driver();
        self.gl.renderbuffer_storage(0x8D41, samples, k.inner, w, h);
        if let Some(e) = self.drivers_errors().first() {
            return Err(*e);
        }
        if let Some(Object::Renderbuffer(_, l)) = self.objects.get_mut(&self.renderbuffer) {
            *l = Some(Level { size: [w, h, 1], kept: k, samples });
        }
        self.epoch += 1;
        if w > 0 && h > 0 {
            self.empty_renderbuffer(&k);
        }
        Ok(())
    }

    /// What was in that memory before must not be seen.
    pub(super) fn empty_renderbuffer(&self, k: &Kept) {
        let (gl, name) = (&self.gl, self.renderbuffer_name(self.renderbuffer));
        let f = gl.new_name(Kind::Framebuffer);
        gl.bind_framebuffer(DRAW_FB, f);
        let at = match (formats::has_depth(k.inner), formats::has_stencil(k.inner)) {
            (true, true) => BOTH_AT,
            (true, false) => DEPTH_AT,
            (false, true) => STENCIL_AT,
            _ => COLOR0,
        };
        gl.attach_renderbuffer(DRAW_FB, at, 0x8D41, name);
        if gl.check_framebuffer(DRAW_FB) == COMPLETE {
            if matches!(formats::sort(k.inner), Sort::Int | Sort::Uint) {
                gl.disable(0x0C11);
                if formats::sort(k.inner) == Sort::Int {
                    gl.clear_ints(0x1800, 0, [0; 4]);
                } else {
                    gl.clear_uints(0x1800, 0, [0; 4]);
                }
                if self.keep.scissor {
                    gl.enable(0x0C11);
                }
            } else {
                self.wipe(if at == COLOR0 { 0x4000 } else { 0x0500 }, [0.0; 4]);
            }
        }
        gl.delete(Kind::Framebuffer, f);
        self.bind_frames();
    }

    /// Changes what is attached to the framebuffer that is bound.
    pub(super) fn attach_to(&mut self, target: u32, at: u32, what: Option<Attached>) -> Done {
        if !(target == BOTH_FB || self.second && matches!(target, READ_FB | DRAW_FB)) {
            return Err(ENUM);
        }
        let colors = if self.second || self.allowed.draw_buffers { self.limits.colors as u32 } else { 1 };
        if !((COLOR0..COLOR0 + colors).contains(&at) || matches!(at, DEPTH_AT | STENCIL_AT | BOTH_AT)) {
            return Err(ENUM);
        }
        let id = if target == READ_FB { self.read_from } else { self.draw_to };
        let second = self.second;
        let f = self.framebuffer_mut(id).ok_or(OPERATION)?;
        // In WebGL 2 the third place only means both others.
        let places: &[u32] = if second && at == BOTH_AT { &[DEPTH_AT, STENCIL_AT] } else { &[at] };
        for p in places {
            match what {
                Some(w) => drop(f.at.insert(*p, w)),
                None => drop(f.at.remove(p)),
            }
        }
        self.epoch += 1;
        Ok(())
    }

    /// `(target, place, kind of texture, texture, level, layer, has a layer)`
    pub(super) fn attach_texture(&mut self, n: &[f64]) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1.0, 1e9) as i32);
        let (id, level, layer, layered) = (u(3), s(4), s(5), u(6) != 0);
        let mut name = 0;
        let mut what = None;
        if id != 0 {
            let t = self.texture(id).ok_or(OPERATION)?;
            name = t.name;
            let face = if layered { t.target } else { u(2) };
            let fits = match t.target {
                FLAT => !layered && face == FLAT,
                CUBE => !layered && is_side(face),
                DEEP | LAYERS => layered,
                _ => false,
            };
            if !fits {
                return Err(if layered || face == FLAT || is_side(face) { OPERATION } else { ENUM });
            }
            let most = self.side_limit(t.target);
            let deepest = if t.target == DEEP { most[2] >> level.clamp(0, 14) } else { most[2] };
            if level < 0 || (most[0] >> level.min(14)) == 0 || layer < 0 || layered && layer >= deepest {
                return Err(VALUE);
            }
            if level > 0 && !self.second && !self.has_levels {
                return Err(VALUE);
            }
            what = Some(Attached::Texture { id, face, level, layer });
        } else if !layered && !(u(2) == FLAT || is_side(u(2))) {
            return Err(ENUM);
        }
        self.attach_to(u(0), u(1), what)?;
        if layered && id != 0 {
            self.gl.attach_layer(u(0), u(1), name, level, layer);
        } else {
            self.gl.attach_2d(u(0), u(1), if layered { FLAT } else { u(2) }, name, level);
        }
        Ok(())
    }

    pub(super) fn draw_buffers(&mut self, n: &[f64]) -> Done {
        let list: Vec<u32> = n.iter().map(|v| *v as i64 as u32).collect();
        if self.draw_to == 0 {
            if list.len() != 1 {
                return Err(OPERATION);
            }
            if !matches!(list[0], 0 | 0x0405) {
                return Err(if (COLOR0..COLOR0 + 32).contains(&list[0]) { OPERATION } else { ENUM });
            }
            self.draws_nothing = list[0] == 0;
            self.gl.draw_buffers(&[self.screen_draws()]);
            return Ok(());
        }
        if list.len() > self.limits.colors {
            return Err(VALUE);
        }
        for (i, b) in list.iter().enumerate() {
            if *b != 0 && *b != COLOR0 + i as u32 {
                return Err(if *b == 0x0405 || (COLOR0..COLOR0 + 32).contains(b) { OPERATION } else { ENUM });
            }
        }
        self.gl.draw_buffers(&list);
        let id = self.draw_to;
        self.framebuffer_mut(id).ok_or(OPERATION)?.draws = list;
        Ok(())
    }

    pub(super) fn blit(&mut self, n: &[f64]) -> Done {
        let s = |i: usize| n.get(i).map_or(0, |v| *v as i64 as i32);
        let (mask, filter) = (s(8) as u32, s(9) as u32);
        if mask & !0x4500 != 0 {
            return Err(VALUE);
        }
        all(&[0x2600, 0x2601], filter)?;
        if mask & 0x0500 != 0 && filter == 0x2601 {
            return Err(OPERATION);
        }
        self.touch();
        self.is_ready(READ_FB)?;
        self.is_ready(DRAW_FB)?;
        if self.draw_to == self.read_from {
            return Err(OPERATION);
        }
        if self.draw_to == 0 && self.samples > 0 {
            // The page does not know that its own picture has several samples;
            // it goes there as if it had one.
            let (_, _, _, samples) = self.read_source().unwrap_or((0, 0, formats::stored(0x8058).ok_or(OPERATION)?, 0));
            if samples > 0 && samples != self.samples {
                return Err(OPERATION);
            }
        }
        if mask & 0x4000 != 0
            && let Ok((_, _, from, _)) = self.read_source()
            && let Some(x) = self.framebuffer(self.draw_to)
        {
            let to = x.draws.iter().filter_map(|p| self.attached(x.at.get(p)?));
            let plain = |s| if s == Sort::Float { Sort::Usual } else { s };
            let sort = plain(formats::sort(from.inner));
            if to.into_iter().any(|l| plain(formats::sort(l.kept.inner)) != sort)
                || filter == 0x2601 && sort != Sort::Usual
            {
                return Err(OPERATION);
            }
        }
        if mask & 0x4000 != 0 {
            self.settle_screen();
        }
        self.gl.blit(s(0), s(1), s(2), s(3), s(4), s(5), s(6), s(7), mask, filter);
        self.bind_frames();
        Ok(())
    }

    /// `(x, y, w, h, format, kind, place in a buffer)`: the bytes, with the
    /// part of the page's picture they are for: rows as they are in there.
    pub(super) fn read_pixels(&mut self, n: &[f64]) -> Result<Option<Answer>, u32> {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let s = |i: usize| n.get(i).map_or(0, |v| v.clamp(-1e9, 1e9) as i32);
        let (x, y, w, h, format, kind) = (s(0), s(1), s(2), s(3), u(4), u(5));
        if w < 0 || h < 0 {
            return Err(VALUE);
        }
        let (pixel, step) = formats::pixel(format, kind).ok_or(ENUM)?;
        self.touch();
        let (fw, fh, from, samples) = self.read_source()?;
        if samples > 0 || self.read_from == 0 && self.reads_nothing {
            return Err(OPERATION);
        }
        let fits = match formats::sort(from.inner) {
            Sort::Int => format == 0x8D99 && kind == 0x1404,
            Sort::Uint => format == 0x8D99 && kind == 0x1405,
            // Exactly what is there is allowed as well.
            _ if format == from.format && kind == from.kind => true,
            Sort::Float => {
                matches!(format, 0x1908) && matches!(kind, 0x1406)
                    || self.second && kind == 0x140B && format == from.format
            }
            Sort::Usual => {
                format == 0x1908 && kind == 0x1401 || from.inner == 0x8059 && format == 0x1908 && kind == 0x8368
            }
        };
        if !fits {
            return Err(OPERATION);
        }
        let to = n.get(6).copied();
        if to.is_some() != (self.bound(PACK) != 0) {
            return Err(OPERATION);
        }
        let pack = self.pack;
        if let Some(at) = to {
            let at = if at >= 0.0 { at as usize } else { return Err(VALUE) };
            let room = self.buffer(self.bound(PACK)).ok_or(OPERATION)?.size.get();
            let needed = pack.needed([w as usize, h as usize, 1], pixel).ok_or(OPERATION)?;
            if !at.is_multiple_of(step) || at.checked_add(needed).is_none_or(|e| e > room) {
                return Err(OPERATION);
            }
            self.settle_screen();
            self.gl.read_pixels_there([x, y, w, h], format, formats::half(kind), at);
            self.bind_frames();
            return Ok(None);
        }
        // Only what is inside; the page keeps the rest of its bytes.
        let (left, top) = ((-x).max(0), (-y).max(0));
        let (cw, ch) = (((fw - x).min(w) - left).max(0), ((fh - y).min(h) - top).max(0));
        let count = cw as usize * ch as usize * pixel;
        let mut bytes = vec![0; count];
        if count > 0 {
            self.settle_screen();
            self.set_pack(&Store::TIGHT);
            self.gl.read_pixels([x + left, y + top, cw, ch], format, formats::half(kind), &mut bytes, count);
            self.set_pack(&pack);
            self.bind_frames();
        }
        let numbers = [left, top, cw, ch, pixel as i32].map(f64::from).to_vec();
        Ok(Some(Answer { numbers, bytes, ..Answer::default() }))
    }
}
