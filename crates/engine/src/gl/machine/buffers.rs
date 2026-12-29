//! Numbers and indices, and where shaders find them.

use super::*;

impl Machine {
    pub(super) fn bind_buffer(&mut self, target: u32, id: Id) -> Done {
        self.is_target(target)?;
        let mut name = 0;
        if id != 0 {
            let b = self.buffer_mut(id).ok_or(OPERATION)?;
            let is_copy = matches!(target, COPY_READ | COPY_WRITE);
            if !is_copy {
                // Indices are for nothing else, so nobody can change them unseen.
                if b.is_used && b.indices.is_some() != (target == ELEMENTS) {
                    return Err(OPERATION);
                }
                if !b.is_used && target == ELEMENTS {
                    let (n, count) = (b.name, b.size.get());
                    let mut bytes = vec![0; count];
                    self.gl.bind_buffer(COPY_READ, n);
                    self.gl.read_buffer_part(COPY_READ, 0, &mut bytes);
                    self.gl.bind_buffer(COPY_READ, self.bound_name(COPY_READ));
                    self.buffer_mut(id).ok_or(OPERATION)?.indices = Some(bytes);
                }
                self.buffer_mut(id).ok_or(OPERATION)?.is_used = true;
            }
            name = self.buffer(id).ok_or(OPERATION)?.name;
        }
        self.gl.bind_buffer(target, name);
        if target == ELEMENTS {
            self.this_array_mut().elements = id;
        } else {
            self.buffers.insert(target, id);
        }
        Ok(())
    }

    pub(super) fn bind_range(&mut self, target: u32, i: u32, id: Id, at: usize, count: Option<usize>) -> Done {
        let most = match target {
            UNIFORM => self.limits.bindings,
            FEEDBACK => FEEDBACKS,
            _ => return Err(ENUM),
        };
        if i as usize >= most {
            return Err(VALUE);
        }
        if target == FEEDBACK && self.is_capturing {
            return Err(OPERATION);
        }
        self.bind_buffer(target, id)?;
        let b = self.buffer(id);
        let name = b.map_or(0, |b| b.name);
        match count.filter(|_| name != 0) {
            Some(n) => self.gl.bind_buffer_range(target, i, name, at as isize, n as isize),
            None => self.gl.bind_buffer_base(target, i, name),
        }
        if target == UNIFORM {
            self.ranges[i as usize] = self.buffer(id).map(|b| Range { room: b.size.clone(), id, at, size: count });
        } else {
            self.captured[i as usize] = self.buffer(id).map(|b| Range { room: b.size.clone(), id, at, size: count });
        }
        Ok(())
    }

    pub(super) fn buffer_data(&mut self, target: u32, size: Option<usize>, data: &[u8], usage: u32) -> Done {
        self.is_target(target)?;
        let new = [0x88E1, 0x88E2, 0x88E5, 0x88E6, 0x88E9, 0x88EA];
        if !([0x88E0, 0x88E4, 0x88E8].contains(&usage) || self.second && new.contains(&usage)) {
            return Err(ENUM);
        }
        let id = self.bound(target);
        self.buffer(id).ok_or(OPERATION)?;
        if target == FEEDBACK && self.is_capturing {
            return Err(OPERATION);
        }
        let empty;
        let data = match size {
            Some(n) if n > 1 << 31 => return Err(MEMORY),
            Some(n) => {
                empty = vec![0; n];
                &empty
            }
            None => data,
        };
        // Asking makes some drivers wait, so only for what may not fit.
        let is_large = data.len() > 16 << 20;
        if is_large {
            self.note_driver();
        }
        self.gl.buffer_data(target, data, usage);
        let is_full = is_large && self.drivers_errors().contains(&MEMORY);
        let b = self.buffer_mut(id).ok_or(OPERATION)?;
        b.size.set(if is_full { 0 } else { data.len() });
        b.usage = usage;
        b.largest.clear();
        if let Some(i) = &mut b.indices {
            *i = if is_full { Vec::new() } else { data.to_vec() };
        }
        if is_full { Err(MEMORY) } else { Ok(()) }
    }

    pub(super) fn copy_buffer(&mut self, from: u32, to: u32, a: usize, b: usize, count: usize) -> Done {
        self.is_target(from)?;
        self.is_target(to)?;
        let (x, y) = (self.bound(from), self.bound(to));
        let (p, q) = (self.buffer(x).ok_or(OPERATION)?, self.buffer(y).ok_or(OPERATION)?);
        let ends = |at: usize, b: &Buffer| at.checked_add(count).is_none_or(|e| e > b.size.get());
        if ends(a, p) || ends(b, q) || x == y && a < b + count && b < a + count {
            return Err(VALUE);
        }
        if p.is_used && q.is_used && p.indices.is_some() != q.indices.is_some() {
            return Err(OPERATION);
        }
        self.gl.copy_buffer(from, to, a as isize, b as isize, count as isize);
        if q.indices.is_some() {
            let mut bytes = vec![0; count];
            self.gl.read_buffer_part(to, b, &mut bytes);
            let q = self.buffer_mut(y).ok_or(OPERATION)?;
            if let Some(i) = &mut q.indices {
                i[b..b + count].copy_from_slice(&bytes);
            }
            q.largest.clear();
        }
        Ok(())
    }

    /// `(place, size, kind, normalized, stride)`
    pub(super) fn pointer(&mut self, n: &[f64], offset: usize, whole: bool) -> Done {
        let u = |i: usize| n.get(i).map_or(0, |v| *v as i64 as u32);
        let (i, size, kind, stride) = (u(0) as usize, u(1) as i32, u(2), n.get(4).map_or(0, |v| *v as i32));
        // Without a buffer this only takes the last one away.
        if self.bound(ARRAY) == 0 && offset == 0 && i < ATTRIBUTES {
            let a = &mut self.this_array_mut().attributes[i];
            (a.buffer, a.room) = (0, None);
            return Ok(());
        }
        let known: &[u32] = match (whole, self.second) {
            (true, _) => &[0x1400, 0x1401, 0x1402, 0x1403, 0x1404, 0x1405],
            (_, false) => &[0x1400, 0x1401, 0x1402, 0x1403, 0x1406],
            _ => &[0x1400, 0x1401, 0x1402, 0x1403, 0x1404, 0x1405, 0x1406, 0x140B, 0x8D9F, 0x8368],
        };
        if i >= ATTRIBUTES || !(1..=4).contains(&size) || !(0..=255).contains(&stride) {
            return Err(VALUE);
        }
        all(known, kind)?;
        let step = bytes_of(kind);
        let is_packed = matches!(kind, 0x8D9F | 0x8368);
        if !offset.is_multiple_of(step)
            || !(stride as usize).is_multiple_of(step)
            || is_packed && size != 4
            || offset > i32::MAX as usize
        {
            return Err(if offset > i32::MAX as usize { VALUE } else { OPERATION });
        }
        let id = self.bound(ARRAY);
        if id == 0 && offset != 0 {
            return Err(OPERATION);
        }
        let room = self.buffer(id).map(|b| b.size.clone());
        let normal = u(3) != 0;
        if room.is_some() {
            if whole {
                self.gl.attribute_pointer_whole(i as u32, size, kind, stride, offset);
            } else {
                self.gl.attribute_pointer(i as u32, size, kind, normal, stride, offset);
            }
        }
        let a = &mut self.this_array_mut().attributes[i];
        *a = Attribute {
            buffer: id,
            room,
            size,
            kind,
            normal: normal && !whole,
            whole,
            stride,
            offset,
            on: a.on,
            is_on: a.is_on,
            divisor: a.divisor,
        };
        Ok(())
    }

    pub(super) fn draw_elements(&mut self, mode: u32, count: i32, kind: u32, at: usize, times: i32) -> Done {
        self.can_draw()?;
        is_mode(mode)?;
        let size = match kind {
            0x1401 => 1,
            0x1403 => 2,
            0x1405 if self.second || self.has_long => 4,
            _ => return Err(ENUM),
        };
        if count < 0 || times < 0 {
            return Err(VALUE);
        }
        if !at.is_multiple_of(size) {
            return Err(OPERATION);
        }
        let (second, id) = (self.second, self.this_array().elements);
        let b = self.buffer_mut(id).ok_or(OPERATION)?;
        let bytes = b.indices.as_ref().ok_or(OPERATION)?;
        let mut top = None;
        if count > 0 {
            let part = at.checked_add(count as usize * size).and_then(|end| bytes.get(at..end)).ok_or(OPERATION)?;
            let key = (kind, at, count as usize);
            let known = b.largest.iter().find(|l| l.0 == key).map(|l| l.1);
            let largest = known.unwrap_or_else(|| largest(part, size, second));
            if known.is_none() {
                if b.largest.len() >= 64 {
                    b.largest.clear();
                }
                b.largest.push((key, largest));
            }
            top = Some(largest);
        }
        self.ready(top, times as u32)?;
        if count > 0 && times > 0 {
            self.gl.draw_elements(mode, count, kind, at, times);
        }
        self.drawn();
        Ok(())
    }
}
