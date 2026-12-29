//! What a page may ask for.

use super::*;

impl Machine {
    pub(super) fn setting(&self, k: u32) -> Result<Answer, u32> {
        let one = |v: f64| Answer { numbers: vec![v], ..Answer::default() };
        let id = |v: Id| one(v.into());
        let gl = &self.gl;
        if k >= 0x8825 && k < 0x8825 + self.limits.colors as u32 {
            let i = (k - 0x8825) as usize;
            let v = match self.framebuffer(self.draw_to) {
                Some(f) => f.draws.get(i).copied().unwrap_or(0),
                None if i == 0 && self.screen_draws() != 0 => 0x0405,
                None => 0,
            };
            return Ok(one(v.into()));
        }
        Ok(match k {
            ARRAY..=0x8895 => id(self.bound(if k == 0x8894 { ARRAY } else { ELEMENTS })),
            0x88ED => id(self.bound(PACK)),
            0x88EF => id(self.bound(UNPACK)),
            0x8A28 => id(self.bound(UNIFORM)),
            0x8C8F => id(self.bound(FEEDBACK)),
            0x8F36 => id(self.bound(COPY_READ)),
            0x8F37 => id(self.bound(COPY_WRITE)),
            0x8CA6 => id(self.draw_to),
            0x8CAA if self.second => id(self.read_from),
            0x8CA7 => id(self.renderbuffer),
            0x8B8D => id(self.program),
            0x85B5 => id(self.array),
            0x8E25 => id(self.feedback),
            0x8919 if self.second => id(self.samplers[self.unit]),
            0x8069 => id(self.units[self.unit][0]),
            0x8514 => id(self.units[self.unit][1]),
            0x806A => id(self.units[self.unit][2]),
            0x8C1D => id(self.units[self.unit][3]),
            0x8E24 => one(f64::from(u8::from(self.is_capturing))),
            0x8E23 => one(f64::from(u8::from(self.is_paused))),
            0x0C02 if self.second => one(match self.framebuffer(self.read_from) {
                Some(f) => f.reads.into(),
                None if self.reads_nothing => 0.0,
                None => f64::from(0x0405),
            }),
            0x8B9A | 0x8B9B => {
                let (_, _, from, _) = self.read_source().map_err(|_| OPERATION)?;
                let pair = match formats::sort(from.inner) {
                    Sort::Usual => (0x1908, 0x1401),
                    Sort::Float => (0x1908, 0x1406),
                    Sort::Int => (0x8D99, 0x1404),
                    Sort::Uint => (0x8D99, 0x1405),
                };
                one(if k == 0x8B9A { pair.1 } else { pair.0 }.into())
            }
            // Bits of the picture that is drawn into.
            0x0D52..=0x0D57 => {
                if self.draw_to != 0 {
                    self.is_ready(DRAW_FB)?;
                }
                let at = |points: &[u32]| {
                    let f = self.framebuffer(self.draw_to)?;
                    self.attached(points.iter().find_map(|p| f.at.get(p))?).map(|l| bits(l.kept.inner))
                };
                let own = [
                    8,
                    8,
                    8,
                    u8::from(self.given.alpha) * 8,
                    24 * u8::from(self.given.depth || self.given.stencil),
                    8 * u8::from(self.given.stencil),
                ];
                let own = [own[0], own[1], own[2], own[3], if self.given.depth { own[4] } else { 0 }, own[5]];
                let i = (k - 0x0D52) as usize;
                let v = match (self.draw_to, i) {
                    (0, _) => own[i],
                    (_, 4) => at(&[DEPTH_AT, BOTH_AT]).map_or(0, |b| b[4]),
                    (_, 5) => at(&[STENCIL_AT, BOTH_AT]).map_or(0, |b| b[5]),
                    _ => at(&[COLOR0]).map_or(0, |b| b[i]),
                };
                one(v.into())
            }
            0x80A8 | 0x80A9 => {
                let samples = match self.framebuffer(self.draw_to) {
                    Some(f) => f.at.values().next().and_then(|a| self.attached(a)).map_or(0, |l| l.samples),
                    None => self.samples,
                };
                one(if k == 0x80A8 { f64::from(u8::from(samples > 0)) } else { samples.into() })
            }
            0x0B21 => one(self.line.into()),
            0x846E => Answer { numbers: vec![1.0, 1.0], ..Answer::default() },
            0x0D33 => one(self.limits.side.into()),
            0x851C => one(self.limits.cube.into()),
            0x84E8 => one(self.limits.renderbuffer.into()),
            0x8073 if self.second => one(self.limits.deep.into()),
            0x88FF if self.second => one(self.limits.layers.into()),
            0x8869 => one(ATTRIBUTES as f64),
            0x8B4D => one(self.limits.units as f64),
            0x8CDF | 0x8824 if self.second || self.allowed.draw_buffers => one(self.limits.colors as f64),
            0x8A2F if self.second => one(self.limits.bindings as f64),
            0x8D57 if self.second => one(self.limits.samples.into()),
            0x8C8B if self.second => one(FEEDBACKS as f64),
            0x84FF if !self.has_slanted => return Err(ENUM),
            0x0D3A => {
                let v = gl.integers(k);
                Answer { numbers: v[..2].iter().map(|v| (*v).min(1 << 15).into()).collect(), ..Answer::default() }
            }
            _ => {
                let (_, count, new) = SETTINGS.iter().find(|s| s.0 == k).ok_or(ENUM)?;
                if *new && !self.second {
                    return Err(ENUM);
                }
                let is_point = matches!(
                    k,
                    0x846D | 0x8005 | 0x0C22 | 0x0B73 | 0x0B70 | 0x8038 | 0x2A00 | 0x80AA | 0x84FD | 0x84FF
                );
                let numbers = if is_point {
                    gl.floats(k)[..usize::from(*count)].iter().map(|v| f64::from(*v)).collect()
                } else {
                    gl.integers(k)[..usize::from(*count)].iter().map(|v| f64::from(*v)).collect()
                };
                Answer { numbers, ..Answer::default() }
            }
        })
    }

    /// What is bound to a numbered place for blocks or for what is captured.
    pub(super) fn indexed(&self, what: u32, i: u32) -> Result<Answer, u32> {
        let (list, fact) = match what {
            0x8A28..=0x8A2A => (&self.ranges[..self.limits.bindings], what - 0x8A28),
            0x8C8F => (&self.captured[..], 0),
            0x8C84 => (&self.captured[..], 1),
            0x8C85 => (&self.captured[..], 2),
            _ => return Err(ENUM),
        };
        let r = list.get(i as usize).ok_or(VALUE)?;
        let v = r.as_ref().map_or(0.0, |r| match fact {
            0 => r.id.into(),
            1 => r.at as f64,
            _ => r.size.unwrap_or(0) as f64,
        });
        Ok(Answer { numbers: vec![v], ..Answer::default() })
    }

    pub(super) fn about_attachment(&self, target: u32, at: u32, what: u32) -> Result<Answer, u32> {
        let one = |v: u32| Ok(Answer::number(v));
        if !(target == BOTH_FB || self.second && matches!(target, READ_FB | DRAW_FB)) {
            return Err(ENUM);
        }
        let id = if target == READ_FB { self.read_from } else { self.draw_to };
        let facts = |inner: u32| {
            let b = bits(inner);
            Ok(Answer::number(match what {
                0x8212..=0x8217 => b[(what - 0x8212) as usize].into(),
                0x8210 => match inner {
                    0x8C43 | 0x8C41 => 0x8C40,
                    _ => 0x2601,
                },
                0x8211 => match formats::sort(inner) {
                    Sort::Usual => 0x8C17,
                    Sort::Float => 0x1406,
                    Sort::Int => 0x1404,
                    Sort::Uint => 0x1405,
                },
                _ => return Err(ENUM),
            }))
        };
        let Some(f) = self.framebuffer(id) else {
            if !self.second {
                return Err(OPERATION);
            }
            let there = match at {
                0x0405 => true,
                0x1801 => self.given.depth,
                0x1802 => self.given.stencil,
                _ => return Err(ENUM),
            };
            return match what {
                0x8CD0 => one(if there { 0x8218 } else { 0 }),
                _ if !there => Err(OPERATION),
                _ => facts(if at == 0x0405 { if self.given.alpha { 0x8058 } else { 0x8051 } } else { 0x88F0 }),
            };
        };
        let is_place =
            (COLOR0..COLOR0 + self.limits.colors as u32).contains(&at) || matches!(at, DEPTH_AT | STENCIL_AT | BOTH_AT);
        if !is_place {
            return Err(ENUM);
        }
        let point = if self.second && at == BOTH_AT { DEPTH_AT } else { at };
        if self.second && at == BOTH_AT && f.at.get(&DEPTH_AT) != f.at.get(&STENCIL_AT) {
            return Err(OPERATION);
        }
        let Some(a) = f.at.get(&point) else {
            return match what {
                0x8CD0 => one(0),
                0x8CD1 if self.second => one(0),
                _ => Err(if self.second { OPERATION } else { ENUM }),
            };
        };
        match (what, a) {
            (0x8CD0, Attached::Renderbuffer(_)) => one(0x8D41),
            (0x8CD0, _) => one(0x1702),
            (0x8CD1, Attached::Renderbuffer(id) | Attached::Texture { id, .. }) => one(*id),
            (0x8CD2, Attached::Texture { level, .. }) => one(*level as u32),
            (0x8CD3, Attached::Texture { face, .. }) => one(if is_side(*face) { *face } else { 0 }),
            (0x8CD4, Attached::Texture { layer, .. }) if self.second => one(*layer as u32),
            _ if self.second => facts(self.attached(a).ok_or(OPERATION)?.kept.inner),
            (0x8210, _) if self.extra.srgb => facts(self.attached(a).ok_or(OPERATION)?.kept.inner),
            _ => Err(ENUM),
        }
    }

    pub(super) fn about_renderbuffer(&self, what: u32) -> Result<Answer, u32> {
        let Some(Object::Renderbuffer(_, l)) = self.objects.get(&self.renderbuffer) else { return Err(OPERATION) };
        let b = l.map_or([0; 6], |l| bits(l.kept.inner));
        Ok(Answer::number(match what {
            0x8D42 => l.map_or(0, |l| l.size[0] as u32),
            0x8D43 => l.map_or(0, |l| l.size[1] as u32),
            0x8D44 => l.map_or(0x8056, |l| l.kept.said),
            0x8D50..=0x8D55 => b[(what - 0x8D50) as usize].into(),
            0x8CAB if self.second => l.map_or(0, |l| l.samples as u32),
            _ => return Err(ENUM),
        }))
    }
}
