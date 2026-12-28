//! AV1.

use super::{Bits, Form, Form8, Front, Job, Step, pack};

const KEY: u32 = 0;
const INTRA: u32 = 2;
const SWITCH: u32 = 3;
/// No picture whose settings go on.
const NONE: u32 = 7;
const ONE: i32 = 1 << 16;
const SAME: [i32; 6] = [0, 0, ONE, 0, 0, ONE];

/// What holds for the whole film.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sequence {
    pub profile: u32,
    pub still: bool,
    pub reduced: bool,
    /// Which layers belong to the film, for each way to watch it, and whether
    /// its heads say more about time.
    pub ways: Vec<(u32, bool)>,
    pub removal_bits: u32,
    /// How many bits the time takes, if each picture has one.
    pub time_bits: Option<u32>,
    pub has_model: bool,
    pub size_bits: (u32, u32),
    pub width: u32,
    pub height: u32,
    /// Bits of a difference of names, and of a name.
    pub name_bits: Option<(u32, u32)>,
    pub large_blocks: bool,
    pub filter_intra: bool,
    pub intra_edge: bool,
    pub inter_intra: bool,
    pub masked: bool,
    pub warped: bool,
    pub dual_filter: bool,
    pub order_bits: u32,
    pub joint: bool,
    pub ref_mvs: bool,
    /// 2: each picture says it.
    pub screen_content: u32,
    pub integer_mv: u32,
    pub super_res: bool,
    pub cdef: bool,
    pub restoration: bool,
    pub bit_depth: u32,
    pub own_uv_q: bool,
    pub grain: bool,
}

/// What later pictures may need of one.
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    place: u8,
    kind: u32,
    order: u32,
    name: u32,
    /// Before it was narrowed, if it was.
    size: (u32, u32),
    motion: [(u32, [i32; 6]); 7],
    deltas: ([i32; 8], [i32; 2]),
    features: [[Option<i32>; 8]; 8],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head {
    pub show_existing: Option<u32>,
    pub kind: u32,
    pub show: bool,
    pub showable: bool,
    pub resilient: bool,
    pub no_cdf_update: bool,
    pub screen_content: bool,
    pub integer_mv: bool,
    pub name: u32,
    pub order: u32,
    pub primary: u32,
    pub refresh: u32,
    /// As coded, and as shown.
    pub coded_width: u32,
    pub width: u32,
    pub height: u32,
    pub denominator: u32,
    pub intra_copy: bool,
    pub refs: [u32; 7],
    pub precise: bool,
    pub filter: u32,
    pub switchable_motion: bool,
    pub ref_mvs: bool,
    pub no_end_update: bool,
    pub columns: Vec<u32>,
    pub rows: Vec<u32>,
    pub tile_bits: u32,
    pub context_tile: u32,
    pub tile_size_bytes: u32,
    pub base_q: u32,
    /// Brightness, and each colour: first the constant part.
    pub q: [i32; 5],
    pub matrix: Option<[u32; 3]>,
    pub segmented: bool,
    pub map_new: bool,
    pub temporal: bool,
    pub features_new: bool,
    pub features: [[Option<i32>; 8]; 8],
    pub delta_q: Option<u32>,
    pub delta_lf: Option<(u32, bool)>,
    pub levels: [u32; 4],
    pub sharpness: u32,
    pub has_deltas: bool,
    pub deltas_new: bool,
    pub deltas: ([i32; 8], [i32; 2]),
    pub damping: u32,
    pub cdef_bits: u32,
    pub cdef: [(u32, u32); 8],
    pub restoration: [u32; 3],
    pub unit: [u32; 3],
    pub transform: u32,
    pub reference_select: bool,
    pub skip_mode: bool,
    pub warped: bool,
    pub reduced_set: bool,
    pub motion: [(u32, [i32; 6]); 7],
}

#[derive(Default)]
pub struct Av1 {
    sequence: Option<Sequence>,
    kept: [Option<Kept>; 8],
    form: Option<Form>,
    now: Option<Now>,
}

/// The picture whose tiles are coming.
struct Now {
    head: Head,
    job: Job,
    tiles: u32,
}

const DELTAS: ([i32; 8], [i32; 2]) = ([1, 0, 0, 0, -1, 0, -1, -1], [0, 0]);

fn log2(from: u32, to: u32) -> u32 {
    (0..32).find(|k| u64::from(from) << k >= u64::from(to)).unwrap_or(31)
}

/// How far `a` is behind `b`, where the numbers begin anew after a while.
fn apart(bits: u32, a: u32, b: u32) -> i32 {
    if bits == 0 {
        return 0;
    }
    let (m, d) = (1i32 << (bits - 1), a as i32 - b as i32);
    (d & (m - 1)) - (d & m)
}

impl Sequence {
    fn read(b: &mut Bits) -> Result<Sequence, String> {
        let mut s = Sequence { profile: b.n(3)?, still: b.bit()?, reduced: b.bit()?, ..Sequence::default() };
        if s.reduced {
            b.n(5)?;
            s.ways.push((0, false));
        } else {
            let mut delay_bits = 0;
            if b.bit()? {
                b.n(32)?;
                b.n(32)?;
                let is_even = b.bit()?;
                if is_even {
                    b.ue()?;
                }
                s.has_model = b.bit()?;
                if s.has_model {
                    delay_bits = b.n(5)? + 1;
                    b.n(32)?;
                    s.removal_bits = b.n(5)? + 1;
                    let time = b.n(5)? + 1;
                    s.time_bits = (!is_even).then_some(time);
                }
            }
            let has_display = b.bit()?;
            for _ in 0..=b.n(5)? {
                let layers = b.n(12)?;
                if b.n(5)? > 7 {
                    b.bit()?;
                }
                let own = s.has_model && b.bit()?;
                if own {
                    b.n(delay_bits)?;
                    b.n(delay_bits)?;
                    b.bit()?;
                }
                if has_display && b.bit()? {
                    b.n(4)?;
                }
                s.ways.push((layers, own));
            }
        }
        s.size_bits = (b.n(4)? + 1, b.n(4)? + 1);
        (s.width, s.height) = (b.n(s.size_bits.0)? + 1, b.n(s.size_bits.1)? + 1);
        if !s.reduced && b.bit()? {
            let short = b.n(4)? + 2;
            s.name_bits = Some((short, b.n(3)? + short + 1));
        }
        s.large_blocks = b.bit()?;
        s.filter_intra = b.bit()?;
        s.intra_edge = b.bit()?;
        (s.screen_content, s.integer_mv) = (2, 2);
        if !s.reduced {
            s.inter_intra = b.bit()?;
            s.masked = b.bit()?;
            s.warped = b.bit()?;
            s.dual_filter = b.bit()?;
            let has_order = b.bit()?;
            if has_order {
                s.joint = b.bit()?;
                s.ref_mvs = b.bit()?;
            }
            if !b.bit()? {
                s.screen_content = b.n(1)?;
            }
            if s.screen_content > 0 && !b.bit()? {
                s.integer_mv = b.n(1)?;
            }
            if has_order {
                s.order_bits = b.n(3)? + 1;
            }
        }
        s.super_res = b.bit()?;
        s.cdef = b.bit()?;
        s.restoration = b.bit()?;
        s.bit_depth = if b.bit()? { 10 } else { 8 };
        // Only what cards know: colours shared by two pixels each way.
        if s.profile != 0 || b.bit()? {
            return Err("ritka AV1".into());
        }
        if b.bit()? && b.n(24)? == 0x01_0D_00 {
            return Err("ritka AV1".into());
        }
        b.bit()?;
        b.n(2)?;
        s.own_uv_q = b.bit()?;
        s.grain = b.bit()?;
        Ok(s)
    }
}

/// A number near to `near`, from `-(1 << n)` to `1 << n`.
fn near(b: &mut Bits, near: i32, n: u32) -> Result<i32, String> {
    let all = 2u32 << n;
    let around = (near + (1 << n)) as u32;
    let (mut v, mut i) = (0, 0);
    loop {
        let bits = if i > 0 { 2 + i } else { 3 };
        if all < v + (3 << bits) {
            v += b.below(all - v + 1)?;
            break;
        }
        if !b.bit()? {
            v += b.n(bits)?;
            break;
        }
        v += 1 << bits;
        i += 1;
    }
    // Numbers on both sides by turns, as long as there are any.
    let back = |r: u32, v: u32| {
        if v > 2 * r {
            v
        } else if v & 1 == 0 {
            r + (v >> 1)
        } else {
            r - v.div_ceil(2)
        }
    };
    let around = around.min(all);
    let v = if around * 2 <= all { back(around, v) } else { all - back(all - around, v.min(all)) };
    Ok(v as i32 - (1 << n))
}

/// Whether the drivers can bend a picture like this.
fn bends(m: &[i32; 6]) -> bool {
    if m[2] <= 0 {
        return false;
    }
    let short = |v: i64| v.clamp(-32768, 32767);
    let round = |v: i64, n: u32| if v < 0 { -((-v + (1 << n >> 1)) >> n) } else { (v + (1 << n >> 1)) >> n };
    let m = m.map(i64::from);
    let n = m[2].ilog2();
    let rest = m[2] - (1 << n);
    let f = if n > 8 { round(rest, n - 8) } else { rest << (8 - n) };
    let factor = ((1 << 22) + (256 + f) / 2) / (256 + f);
    let one = i64::from(ONE);
    let (a, b) = (short(m[2] - one), short(m[3]));
    let c = short(round((m[4] << 16) * factor, n + 14));
    let d = short(m[5] - round(m[3] * m[4] * factor, n + 14) - one);
    let [a, b, c, d] = [a, b, c, d].map(|v| (round(v, 6) << 6).abs());
    4 * a + 7 * b < one && 4 * c + 4 * d < one
}

impl Av1 {
    fn known(&self, i: u32) -> Result<&Kept, String> {
        self.kept[i as usize & 7].as_ref().ok_or_else(|| "hiányzó AV1-kép".into())
    }

    /// The pictures that are not named, only the last one and one more.
    fn guess(&self, s: &Sequence, order: u32, last: u32, gold: u32) -> Result<[u32; 7], String> {
        let mut at = [0; 8];
        for (i, a) in (0..).zip(&mut at) {
            *a = apart(s.order_bits, self.known(i)?.order, order);
        }
        let mut used = [false; 8];
        (used[last as usize], used[gold as usize]) = (true, true);
        let mut refs = [None; 7];
        (refs[0], refs[3]) = (Some(last), Some(gold));
        // The latest one ahead, then the two nearest ones ahead.
        let ahead = |used: &[bool; 8]| (0..8usize).filter(|i| !used[*i] && at[*i] >= 0).collect::<Vec<_>>();
        if let Some(i) = ahead(&used).into_iter().max_by_key(|i| (at[*i], *i)) {
            refs[6] = Some(i as u32);
            used[i] = true;
        }
        for r in [4, 5] {
            if let Some(i) = ahead(&used).into_iter().min_by_key(|i| (at[*i], *i)) {
                refs[r] = Some(i as u32);
                used[i] = true;
            }
        }
        for r in refs[1..].iter_mut().filter(|r| r.is_none()) {
            if let Some(i) = (0..8).filter(|i| !used[*i] && at[*i] < 0).max_by_key(|i| (at[*i], *i)) {
                *r = Some(i as u32);
                used[i] = true;
            }
        }
        let first = (0..8usize).min_by_key(|i| (at[*i], *i)).unwrap_or(0) as u32;
        Ok(refs.map(|r| r.unwrap_or(first)))
    }

    fn size(&self, b: &mut Bits, s: &Sequence, h: &mut Head, own: bool, by_refs: bool) -> Result<(), String> {
        let mut found = None;
        if by_refs {
            for r in h.refs {
                if b.bit()? {
                    found = Some(self.known(r)?.size);
                    break;
                }
            }
        }
        (h.width, h.height) = match found {
            Some(size) => size,
            None if own => (b.n(s.size_bits.0)? + 1, b.n(s.size_bits.1)? + 1),
            None => (s.width, s.height),
        };
        h.denominator = if s.super_res && b.bit()? { 9 + b.n(3)? } else { 8 };
        h.coded_width = ((h.width * 8 + h.denominator / 2) / h.denominator).max(h.width.min(16));
        if found.is_none() && b.bit()? {
            b.n(32)?;
        }
        Ok(())
    }

    fn tiles(b: &mut Bits, s: &Sequence, h: &mut Head) -> Result<(), String> {
        let block = 6 + u32::from(s.large_blocks);
        let (w, t) = (h.coded_width.div_ceil(1 << block), h.height.div_ceil(1 << block));
        let widest = 4096 >> block;
        let largest = (4096 * 2304) >> (2 * block);
        let least_columns = log2(widest, w);
        let least = log2(largest, w * t).max(least_columns);
        let even = |all: u32, n: u32| {
            let one = 1 + ((all - 1) >> n);
            (0..all.div_ceil(one)).map(|i| one.min(all - i * one)).collect::<Vec<_>>()
        };
        let (columns, rows);
        if b.bit()? {
            let more = |b: &mut Bits, mut n: u32, most: u32| {
                while n < most && b.bit()? {
                    n += 1;
                }
                Ok::<_, String>(n)
            };
            columns = more(b, least_columns, log2(1, w.min(64)))?;
            h.columns = even(w, columns);
            rows = more(b, least.saturating_sub(columns), log2(1, t.min(64)))?;
            h.rows = even(t, rows);
        } else {
            let list = |b: &mut Bits, all: u32, most: u32| {
                let (mut at, mut out) = (0, Vec::new());
                while at < all && out.len() < 64 {
                    let most = most.min(all - at);
                    let one = if most > 1 { 1 + b.below(most)? } else { 1 };
                    out.push(one);
                    at += one;
                }
                if at == all { Ok(out) } else { Err(String::from("hibás AV1")) }
            };
            h.columns = list(b, w, widest)?;
            let area = if least > 0 { (w * t) >> (least + 1) } else { w * t };
            let wide = h.columns.iter().copied().max().unwrap_or(1);
            h.rows = list(b, t, (area / wide).max(1))?;
            (columns, rows) = (log2(1, h.columns.len() as u32), log2(1, h.rows.len() as u32));
        }
        h.tile_bits = columns + rows;
        if h.tile_bits > 0 {
            h.context_tile = b.n(h.tile_bits)?;
            h.tile_size_bytes = b.n(2)? + 1;
        }
        if h.columns.len() > 64 || h.rows.len() > 64 || h.context_tile as usize >= h.columns.len() * h.rows.len() {
            return Err("hibás AV1".into());
        }
        Ok(())
    }

    fn quantizer(b: &mut Bits, s: &Sequence, h: &mut Head) -> Result<(), String> {
        let delta = |b: &mut Bits| if b.bit()? { b.signed(7) } else { Ok(0) };
        h.base_q = b.n(8)?;
        h.q[0] = delta(b)?;
        let differ = s.own_uv_q && b.bit()?;
        (h.q[1], h.q[2]) = (delta(b)?, delta(b)?);
        (h.q[3], h.q[4]) = if differ { (delta(b)?, delta(b)?) } else { (h.q[1], h.q[2]) };
        if b.bit()? {
            let (y, u) = (b.n(4)?, b.n(4)?);
            h.matrix = Some([y, u, if s.own_uv_q { b.n(4)? } else { u }]);
        }
        Ok(())
    }

    /// Whether nothing is lost anywhere in the picture.
    fn parts(&self, b: &mut Bits, h: &mut Head) -> Result<bool, String> {
        h.segmented = b.bit()?;
        if h.segmented {
            (h.map_new, h.features_new) = (true, true);
            if h.primary != NONE {
                h.map_new = b.bit()?;
                h.temporal = h.map_new && b.bit()?;
                h.features_new = b.bit()?;
            }
            if h.features_new {
                for f in &mut h.features {
                    // Quantizer, four filters, reference, and two that are
                    // only there or not.
                    for (v, n) in f.iter_mut().zip([9, 7, 7, 7, 7, 3, 0, 0]) {
                        if b.bit()? {
                            *v = Some(if n > 3 { b.signed(n)? } else { b.n(n)? as i32 });
                        }
                    }
                }
            } else {
                h.features = self.known(h.refs[h.primary as usize])?.features;
            }
        }
        let is_free = |f: &[Option<i32>; 8]| (h.base_q as i32 + f[0].unwrap_or(0)).clamp(0, 255) == 0;
        Ok(h.q == [0; 5] && h.features.iter().all(is_free))
    }

    fn filters(&self, b: &mut Bits, s: &Sequence, h: &mut Head, is_exact: bool) -> Result<(), String> {
        h.deltas = DELTAS;
        if !is_exact && !h.intra_copy {
            (h.levels[0], h.levels[1]) = (b.n(6)?, b.n(6)?);
            if h.levels[0] != 0 || h.levels[1] != 0 {
                (h.levels[2], h.levels[3]) = (b.n(6)?, b.n(6)?);
            }
            h.sharpness = b.n(3)?;
            if h.primary != NONE {
                h.deltas = self.known(h.refs[h.primary as usize])?.deltas;
            }
            h.has_deltas = b.bit()?;
            h.deltas_new = h.has_deltas && b.bit()?;
            if h.deltas_new {
                for d in h.deltas.0.iter_mut().chain(&mut h.deltas.1) {
                    if b.bit()? {
                        *d = b.signed(7)?;
                    }
                }
            }
            if s.cdef {
                (h.damping, h.cdef_bits) = (b.n(2)?, b.n(2)?);
                for c in &mut h.cdef[..1 << h.cdef_bits] {
                    *c = (b.n(6)?, b.n(6)?);
                }
            }
        }
        h.unit = [8; 3];
        if (!is_exact || h.denominator != 8) && s.restoration && !h.intra_copy {
            for r in &mut h.restoration {
                *r = [0, 3, 1, 2][b.n(2)? as usize];
            }
            if h.restoration != [0; 3] {
                let mut unit = 6 + u32::from(s.large_blocks);
                if b.bit()? {
                    unit += 1;
                    if !s.large_blocks {
                        unit += b.n(1)?;
                    }
                }
                let colors = if h.restoration[1..] == [0; 2] { unit } else { unit - b.n(1)? };
                h.unit = [unit, colors, colors];
            }
        }
        Ok(())
    }

    /// Whether blocks may take the mean of two pictures without saying so.
    fn may_skip(&self, s: &Sequence, h: &Head) -> Result<bool, String> {
        if !h.reference_select || s.order_bits == 0 {
            return Ok(false);
        }
        let mut orders = [0; 7];
        for (o, r) in orders.iter_mut().zip(h.refs) {
            *o = apart(s.order_bits, self.known(r)?.order, h.order);
        }
        let before = orders.iter().filter(|o| **o < 0).max();
        let is_after = orders.iter().any(|o| *o > 0);
        Ok(before.is_some_and(|b| is_after || orders.iter().any(|o| o < b)))
    }

    fn motion(&self, b: &mut Bits, h: &mut Head) -> Result<(), String> {
        for i in 0..7 {
            let kind = match () {
                () if !b.bit()? => 0,
                () if b.bit()? => 2,
                () if b.bit()? => 1,
                () => 3,
            };
            if kind == 0 {
                continue;
            }
            let old = if h.primary == NONE { SAME } else { self.known(h.refs[h.primary as usize])?.motion[i].1 };
            let mut m = SAME;
            let (bits, shift) = if kind >= 2 {
                m[2] = ONE + 2 * near(b, (old[2] - ONE) >> 1, 12)?;
                m[3] = 2 * near(b, old[3] >> 1, 12)?;
                (12, 10)
            } else {
                (9 - u32::from(!h.precise), 13 + u32::from(!h.precise))
            };
            if kind == 3 {
                m[4] = 2 * near(b, old[4] >> 1, 12)?;
                m[5] = ONE + 2 * near(b, (old[5] - ONE) >> 1, 12)?;
            } else {
                (m[4], m[5]) = (-m[3], m[2]);
            }
            m[0] = near(b, old[0] >> shift, bits)? << shift;
            m[1] = near(b, old[1] >> shift, bits)? << shift;
            h.motion[i] = (kind, m);
        }
        Ok(())
    }

    fn head(&self, b: &mut Bits, s: &Sequence, (temporal, spatial): (u32, u32)) -> Result<Head, String> {
        let mut h = Head { show: true, resilient: true, primary: NONE, ..Head::default() };
        h.motion = [(0, SAME); 7];
        if !s.reduced {
            if b.bit()? {
                h.show_existing = Some(b.n(3)?);
                return Ok(h);
            }
            h.kind = b.n(2)?;
            h.show = b.bit()?;
            if h.show {
                b.n(s.time_bits.unwrap_or(0))?;
            }
            h.showable = if h.show { h.kind != KEY } else { b.bit()? };
            h.resilient = h.kind == SWITCH || h.kind == KEY && h.show || b.bit()?;
        }
        let is_alone = h.kind == KEY || h.kind == INTRA;
        h.no_cdf_update = b.bit()?;
        h.screen_content = if s.screen_content == 2 { b.bit()? } else { s.screen_content == 1 };
        h.integer_mv = h.screen_content && if s.integer_mv == 2 { b.bit()? } else { s.integer_mv == 1 } || is_alone;
        h.name = b.n(s.name_bits.map_or(0, |n| n.1))?;
        let own_size = !s.reduced && (h.kind == SWITCH || b.bit()?);
        h.order = b.n(s.order_bits)?;
        if !is_alone && !h.resilient {
            h.primary = b.n(3)?;
        }
        if s.has_model && b.bit()? {
            for (layers, _) in s.ways.iter().filter(|w| w.1) {
                if *layers == 0 || layers >> temporal & 1 == 1 && layers >> (spatial + 8) & 1 == 1 {
                    b.n(s.removal_bits)?;
                }
            }
        }
        h.refresh = if h.kind == SWITCH || h.kind == KEY && h.show { 0xFF } else { b.n(8)? };
        if (!is_alone || h.refresh != 0xFF) && h.resilient && s.order_bits > 0 {
            for _ in 0..8 {
                b.n(s.order_bits)?;
            }
        }
        if is_alone {
            self.size(b, s, &mut h, own_size, false)?;
            h.intra_copy = h.screen_content && h.denominator == 8 && b.bit()?;
        } else {
            let is_short = s.order_bits > 0 && b.bit()?;
            if is_short {
                let (last, gold) = (b.n(3)?, b.n(3)?);
                h.refs = self.guess(s, h.order, last, gold)?;
            }
            for i in 0..7 {
                if !is_short {
                    h.refs[i] = b.n(3)?;
                }
                if let Some((short, bits)) = s.name_bits {
                    let name = h.name.wrapping_sub(b.n(short)? + 1) & ((1 << bits) - 1);
                    if self.known(h.refs[i])?.name != name {
                        return Err("hiányzó AV1-kép".into());
                    }
                }
            }
            let by_refs = own_size && !h.resilient;
            self.size(b, s, &mut h, own_size, by_refs)?;
            h.precise = !h.integer_mv && b.bit()?;
            h.filter = if b.bit()? { 4 } else { b.n(2)? };
            h.switchable_motion = b.bit()?;
            h.ref_mvs = !h.resilient && s.ref_mvs && b.bit()?;
        }
        h.no_end_update = s.reduced || h.no_cdf_update || b.bit()?;
        Av1::tiles(b, s, &mut h)?;
        Av1::quantizer(b, s, &mut h)?;
        let is_exact = self.parts(b, &mut h)?;
        if h.base_q > 0 && b.bit()? {
            h.delta_q = Some(b.n(2)?);
            if !h.intra_copy && b.bit()? {
                h.delta_lf = Some((b.n(2)?, b.bit()?));
            }
        }
        self.filters(b, s, &mut h, is_exact)?;
        h.transform = if is_exact { 0 } else { 1 + b.n(1)? };
        h.reference_select = !is_alone && b.bit()?;
        h.skip_mode = self.may_skip(s, &h)? && b.bit()?;
        h.warped = !is_alone && !h.resilient && s.warped && b.bit()?;
        h.reduced_set = b.bit()?;
        if !is_alone {
            self.motion(b, &mut h)?;
        }
        if s.grain && (h.show || h.showable) && b.bit()? {
            // Those are drawn over the picture, not into it.
            return Err("AV1 filmszemcsével".into());
        }
        Ok(h)
    }

    /// `DXVA_PicParams_AV1`
    fn about(&self, s: &Sequence, h: &Head, target: u8) -> Vec<u8> {
        let on = u32::from;
        let mut f = Form8::default();
        f.u32(h.width).u32(h.height).u32(s.width).u32(s.height);
        f.u8(target).u8(h.denominator as u8).u8(s.bit_depth as u8).u8(s.profile as u8);
        f.u8(h.columns.len() as u8).u8(h.rows.len() as u8).u16(h.context_tile);
        for l in [&h.columns, &h.rows] {
            (0..64).for_each(|i| {
                f.u16(l.get(i).copied().unwrap_or(0));
            });
        }
        f.u32(pack(&[
            (on(s.large_blocks), 1),
            (on(s.intra_edge), 1),
            (on(s.inter_intra), 1),
            (on(s.masked), 1),
            (on(s.warped), 1),
            (on(s.dual_filter), 1),
            (on(s.joint), 1),
            (on(h.screen_content), 1),
            (on(h.integer_mv), 1),
            (on(s.cdef), 1),
            (on(s.restoration), 1),
            (0, 1),
            (on(h.intra_copy), 1),
            (on(h.precise), 1),
            (on(h.switchable_motion), 1),
            (on(s.filter_intra), 1),
            (on(h.no_end_update), 1),
            (on(h.no_cdf_update), 1),
            (on(h.reference_select), 1),
            (on(h.skip_mode), 1),
            (on(h.reduced_set), 1),
            (on(h.denominator != 8), 1),
            (h.transform, 2),
            (on(h.ref_mvs), 1),
            (on(s.ref_mvs), 1),
            (1, 1),
        ]));
        f.u8(pack(&[(h.kind, 2), (on(h.show), 1), (on(h.showable), 1), (1, 1), (1, 1)]) as u8);
        f.u8(h.primary as u8).u8(h.order as u8).u8(s.order_bits as u8);
        for (r, (kind, m)) in h.refs.iter().zip(&h.motion) {
            let known = self.kept[*r as usize].as_ref();
            let (w, t) = known.map_or((0, 0), |k| k.size);
            f.u32(w).u32(t);
            m.iter().for_each(|v| {
                f.i32(*v);
            });
            f.u8(pack(&[(on(!bends(m)), 1), (*kind, 2)]) as u8);
            f.u8(if known.is_some() { *r as u8 } else { 0xFF }).u16(0);
        }
        self.kept.iter().for_each(|k| {
            f.u8(k.as_ref().map_or(0xFF, |k| k.place));
        });
        // Filters at the edges of blocks.
        h.levels.iter().for_each(|l| {
            f.u8(*l as u8);
        });
        let (lf, many) = h.delta_lf.unwrap_or_default();
        f.u8(h.sharpness as u8);
        f.u8(pack(&[(on(h.has_deltas), 1), (on(h.deltas_new), 1), (on(many), 1), (on(h.delta_lf.is_some()), 1)]) as u8);
        h.deltas.0.iter().chain(&h.deltas.1).for_each(|d| {
            f.i8(*d);
        });
        f.u8(lf as u8);
        h.restoration.iter().for_each(|r| {
            f.u8(*r as u8);
        });
        h.unit.iter().for_each(|u| {
            f.u16(*u);
        });
        f.u16(0);
        // The quantizer.
        f.u8(pack(&[(on(h.delta_q.is_some()), 1), (h.delta_q.unwrap_or(0), 2)]) as u8).u8(h.base_q as u8);
        let [y, u_dc, u_ac, v_dc, v_ac] = h.q;
        f.i8(y).i8(u_dc).i8(v_dc).i8(u_ac).i8(v_ac);
        (0..3).for_each(|i| {
            f.u8(h.matrix.map_or(0xFF, |m| m[i] as u8));
        });
        f.u16(0);
        // Filters along edges in the picture.
        f.u8(pack(&[(h.damping, 2), (h.cdef_bits, 2)]) as u8);
        let strength = |v: u32| pack(&[(v >> 2, 6), (v & 3, 2)]) as u8;
        h.cdef.iter().for_each(|c| {
            f.u8(strength(c.0));
        });
        h.cdef.iter().for_each(|c| {
            f.u8(strength(c.1));
        });
        f.u8(h.filter as u8);
        // The parts of the picture.
        let flags = [(on(h.segmented), 1), (on(h.map_new), 1), (on(h.features_new), 1), (on(h.temporal), 1)];
        f.u8(pack(&flags) as u8).all(&[0; 3]);
        h.features.iter().for_each(|p| {
            f.u8(pack(&p.map(|v| (on(v.is_some()), 1))) as u8);
        });
        h.features.iter().flatten().for_each(|v| {
            f.i16(v.unwrap_or(0));
        });
        // Grain, and a number that some drivers stumble over.
        f.0.resize(912, 0);
        f.0
    }

    fn begin(&mut self, h: Head, s: &Sequence, out: &mut Vec<Step>) -> Result<(), String> {
        let form = Form { width: s.width, height: s.height, places: 9, is_deep: s.bit_depth == 10 };
        if h.width > s.width || h.height > s.height {
            return Err("hibás AV1".into());
        }
        if self.form != Some(form) {
            if h.kind != KEY || h.refresh != 0xFF {
                return Err("a kép mérete menet közben változik".into());
            }
            self.kept = Default::default();
            self.form = Some(form);
            out.push(Step::Form(form));
        }
        let is_free = |p: &u8| !self.kept.iter().flatten().any(|k| k.place == *p);
        let target = (0..form.places).find(is_free).ok_or("túl sok AV1-kép")?;
        let mut from = Vec::new();
        if h.kind != KEY && h.kind != INTRA {
            for r in h.refs {
                from.push(self.known(r)?.place);
            }
        }
        let about = self.about(s, &h, target);
        self.now = Some(Now { head: h, job: Job { target, from, about, ..Job::default() }, tiles: 0 });
        Ok(())
    }

    /// A group of tiles, and what follows when it was the last one.
    fn group(&mut self, pts: i64, b: &[u8], out: &mut Vec<Step>) -> Result<(), String> {
        let broken = || String::from("hibás AV1");
        let Some(now) = &mut self.now else { return Err(broken()) };
        let h = &now.head;
        let (columns, all) = (h.columns.len() as u32, (h.columns.len() * h.rows.len()) as u32);
        let mut bits = Bits::new(b);
        let (mut first, mut last) = (0, all - 1);
        if all > 1 && bits.bit()? {
            (first, last) = (bits.n(h.tile_bits)?, bits.n(h.tile_bits)?);
        }
        bits.align();
        if first != now.tiles || last < first || last >= all {
            return Err(broken());
        }
        let mut rest = b.get(bits.place() / 8..).ok_or_else(broken)?;
        for i in first..=last {
            let mut size = rest.len();
            if i < last {
                let (n, tail) = rest.split_at_checked(h.tile_size_bytes as usize).ok_or_else(broken)?;
                size = n.iter().rev().fold(0, |v, b| v << 8 | usize::from(*b)) + 1;
                rest = tail;
            }
            let (tile, tail) = rest.split_at_checked(size).ok_or_else(broken)?;
            rest = tail;
            let mut f = Form8(std::mem::take(&mut now.job.parts));
            f.u32(now.job.data.len() as u32).u32(size as u32);
            // No other picture stands behind the tile.
            f.u16(i / columns).u16(i % columns).u16(0).u8(0xFF).u8(0);
            now.job.parts = f.0;
            now.job.data.extend_from_slice(tile);
        }
        now.tiles = last + 1;
        if now.tiles < all {
            return Ok(());
        }
        let Some(Now { head: h, job, .. }) = self.now.take() else { return Ok(()) };
        let place = job.target;
        out.push(Step::Decode(Box::new(job)));
        let new = Kept {
            place,
            kind: h.kind,
            order: h.order,
            name: h.name,
            size: (h.width, h.height),
            motion: h.motion,
            deltas: h.deltas,
            features: h.features,
        };
        for (i, k) in self.kept.iter_mut().enumerate() {
            if h.refresh >> i & 1 == 1 {
                *k = Some(new.clone());
            }
        }
        if h.show {
            out.push(Step::Show { place, pts, seen: [0, 0, h.width, h.height] });
        }
        Ok(())
    }
}

impl Front for Av1 {
    fn feed(&mut self, pts: i64, sample: &[u8]) -> Result<Vec<Step>, String> {
        let mut out = Vec::new();
        let mut rest = sample;
        while !rest.is_empty() {
            let mut b = Bits::new(rest);
            b.bit()?;
            let kind = b.n(4)?;
            let (has_more, has_size) = (b.bit()?, b.bit()?);
            b.bit()?;
            let layer = if has_more { (b.n(3)?, b.n(2)?) } else { (0, 0) };
            b.n(if has_more { 3 } else { 0 })?;
            let mut size = 0u64;
            if has_size {
                for i in 0..8 {
                    let v = b.n(8)?;
                    size |= u64::from(v & 0x7F) << (7 * i);
                    if v & 0x80 == 0 {
                        break;
                    }
                }
            }
            let from = b.place() / 8;
            let size = if has_size { size as usize } else { rest.len() - from };
            let body = rest.get(from..).and_then(|r| r.get(..size)).ok_or("csonka AV1")?;
            rest = &rest[from + size..];
            if kind == 1 {
                let s = Sequence::read(&mut Bits::new(body))?;
                // Pictures of several sizes in one: the largest one counts.
                if s.ways.first().is_some_and(|w| w.0 >> 8 > 1) {
                    return Err("ritka AV1".into());
                }
                self.sequence = Some(s);
                continue;
            }
            let Some(s) = self.sequence.clone().filter(|_| [3, 4, 6].contains(&kind)) else { continue };
            let layers = s.ways.first().map_or(0, |w| w.0);
            if has_more && layers != 0 && (layers >> layer.0 & 1 == 0 || layers >> (layer.1 + 8) & 1 == 0) {
                continue;
            }
            if kind == 4 {
                self.group(pts, body, &mut out)?;
                continue;
            }
            // The same head again.
            if self.now.is_some() {
                continue;
            }
            let mut b = Bits::new(body);
            let h = self.head(&mut b, &s, layer)?;
            if let Some(i) = h.show_existing {
                let k = self.known(i)?.clone();
                out.push(Step::Show { place: k.place, pts, seen: [0, 0, k.size.0, k.size.1] });
                if k.kind == KEY {
                    self.kept = std::array::from_fn(|_| Some(k.clone()));
                }
                continue;
            }
            self.begin(h, &s, &mut out)?;
            if kind == 6 {
                b.align();
                self.group(pts, body.get(b.place() / 8..).unwrap_or(&[]), &mut out)?;
            }
        }
        Ok(out)
    }

    fn reset(&mut self) {
        self.kept = Default::default();
        self.now = None;
    }
}
