//! H.265. Reading the parameter sets and the heads of the slices is left to
//! our own decoder.

use super::{Bits, Form, Form8, Front, Job, Step, pack};
use rusty_h265::bits::BitReader;
use rusty_h265::nal::{NalHeader, NalType, split_annex_b, unescape};
use rusty_h265::ps::{Pps, ScalingList, Sps, parse_pps, parse_sps};
use rusty_h265::slice::{SliceHeader, parse_slice_header};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
enum Need {
    Nobody,
    Soon,
    Long,
}

struct Kept {
    place: u8,
    order: i32,
    need: Need,
    /// Not shown yet: its time, and how many came after it.
    waits: Option<(i64, u32)>,
}

pub struct H265 {
    sps: [Option<Arc<Sps>>; 16],
    pps: [Option<Arc<Pps>>; 64],
    /// That of the current picture.
    active: Option<Arc<Sps>>,
    kept: Vec<Kept>,
    /// Nothing yet, or the film begins anew.
    fresh: bool,
    /// Pictures that lean on others from before the beginning are left out.
    leaves_out: bool,
    last_order: i32,
    form: Option<Form>,
    seen: [u32; 4],
    count: u32,
}

impl Default for H265 {
    fn default() -> H265 {
        H265 {
            sps: [const { None }; 16],
            pps: [const { None }; 64],
            active: None,
            kept: Vec::new(),
            fresh: true,
            leaves_out: true,
            last_order: 0,
            form: None,
            seen: [0; 4],
            count: 0,
        }
    }
}

/// Places of what a picture is made from: shown earlier, shown later, and kept
/// for long.
#[derive(Default)]
struct Wanted {
    before: Vec<u8>,
    after: Vec<u8>,
    long: Vec<u8>,
}

/// How many pictures the set names that the one in this slice leans on. The
/// driver wants to know, to find its way through the head.
fn named_by_other(sps: &Sps, pps: &Pps, nal: &NalHeader, head: &[u8]) -> Result<u32, String> {
    let mut b = Bits::new(head);
    b.bit()?;
    if nal.nal_type.is_irap() {
        b.bit()?;
    }
    b.ue()?;
    b.n(pps.num_extra_slice_header_bits.into())?;
    b.ue()?;
    b.n(pps.output_flag_present.into())?;
    b.n(sps.log2_max_poc_lsb.into())?;
    if b.bit()? || sps.st_rps.is_empty() || !b.bit()? {
        return Ok(0);
    }
    let back = b.ue()? as usize + 1;
    let other = sps.st_rps.len().checked_sub(back).and_then(|i| sps.st_rps.get(i)).ok_or("hibás H.265")?;
    Ok(other.num_delta_pocs() as u32)
}

fn weights(l: &ScalingList) -> Vec<u8> {
    let mut f = Form8::default();
    l.lists[0].iter().for_each(|m| {
        f.all(&m[..16]);
    });
    l.lists[1].iter().chain(&l.lists[2]).for_each(|m| {
        f.all(m);
    });
    f.all(&l.lists[3][0]).all(&l.lists[3][3]);
    f.all(&l.dc[0]).u8(l.dc[1][0]).u8(l.dc[1][3]);
    f.0
}

impl H265 {
    /// Shows the first one of those that wait.
    fn show_one(&mut self, out: &mut Vec<Step>) -> bool {
        let first = self.kept.iter_mut().filter(|k| k.waits.is_some()).min_by_key(|k| k.order);
        let Some((k, (pts, _))) = first.and_then(|k| k.waits.take().map(|w| (k, w))) else { return false };
        out.push(Step::Show { place: k.place, pts, seen: self.seen });
        self.tidy();
        true
    }

    fn tidy(&mut self) {
        self.kept.retain(|k| k.need != Need::Nobody || k.waits.is_some());
    }

    /// Shows what has to be shown before there is room for more.
    fn make_room(&mut self, sps: &Sps, is_new: bool, out: &mut Vec<Step>) {
        let o = &sps.ordering[usize::from(sps.max_sub_layers_minus1).min(7)];
        loop {
            let waiting = self.kept.iter().filter(|k| k.waits.is_some()).count();
            let latest = o.max_num_reorder_pics + o.max_latency_increase_plus1;
            let is_late = |k: &Kept| k.waits.is_some_and(|w| w.1 + 1 >= latest);
            let too_late = o.max_latency_increase_plus1 != 0 && self.kept.iter().any(is_late);
            let full = is_new && self.kept.len() > o.max_dec_pic_buffering_minus1 as usize;
            if !(waiting > o.max_num_reorder_pics as usize || too_late || full) || !self.show_one(out) {
                return;
            }
        }
    }

    /// Keeps the pictures that the slice names and says where they are.
    fn choose(&mut self, sps: &Sps, s: &SliceHeader, order: i32) -> Result<Wanted, String> {
        let round = 1i32 << sps.log2_max_poc_lsb;
        let mut need = vec![Need::Nobody; self.kept.len()];
        let mut wanted = Wanted::default();
        for l in &s.long_term {
            let mut at = l.poc_lsb as i32;
            if l.delta_poc_msb_present {
                at += order - (l.delta_poc_msb_cycle as i32).wrapping_mul(round) - (order & (round - 1));
            }
            let is = |k: &Kept| if l.delta_poc_msb_present { k.order == at } else { k.order & (round - 1) == at };
            let found = self.kept.iter().position(|k| k.need != Need::Nobody && is(k));
            if let Some(i) = found {
                need[i] = Need::Long;
            }
            if l.used_by_curr_pic {
                wanted.long.push(self.kept[found.ok_or("hiányzó H.265-kép")?].place);
            }
        }
        for (list, is_before) in [(&s.st_rps.neg, true), (&s.st_rps.pos, false)] {
            for (d, used) in list {
                let found = self.kept.iter().position(|k| k.need == Need::Soon && k.order == order + d);
                if let Some(i) = found.filter(|i| need[*i] == Need::Nobody) {
                    need[i] = Need::Soon;
                }
                if *used {
                    let place = self.kept[found.ok_or("hiányzó H.265-kép")?].place;
                    if is_before { wanted.before.push(place) } else { wanted.after.push(place) }
                }
            }
        }
        self.kept.iter_mut().zip(need).for_each(|(k, n)| k.need = n);
        if wanted.before.len().max(wanted.after.len()).max(wanted.long.len()) > 8 {
            return Err("hibás H.265".into());
        }
        Ok(wanted)
    }

    /// `None` if the picture is left out.
    fn begin(&mut self, pts: i64, nal: &NalHeader, body: &[u8], out: &mut Vec<Step>) -> Result<Option<Job>, String> {
        let kind = nal.nal_type;
        let part = &body[..body.len().min(8 << 10)];
        let raw = unescape(part).data;
        let known = |id: u8| {
            let p = self.pps.get(usize::from(id))?.as_ref()?;
            Some((&**self.sps.get(usize::from(p.sps_id))?.as_ref()?, &**p))
        };
        let s = parse_slice_header(&mut BitReader::new(&raw), nal, &known, None).map_err(|e| format!("H.265: {e}"))?;
        let pps = self.pps[usize::from(s.pps_id)].clone().ok_or("hibás H.265")?;
        let sps = self.sps[usize::from(pps.sps_id)].clone().ok_or("hibás H.265")?;

        let is_begin = kind.is_irap() && (kind.is_idr() || kind.is_bla() || self.fresh);
        if kind.is_irap() {
            self.leaves_out = is_begin;
        }
        if kind.is_rasl() && self.leaves_out || !kind.is_irap() && self.fresh {
            return Ok(None);
        }
        let deep = (sps.bit_depth_luma, sps.bit_depth_chroma);
        if sps.chroma_format_idc != 1
            || ![(8, 8), (10, 10)].contains(&deep)
            || sps.range_extension
            || pps.range_extension
        {
            return Err("ritka H.265".into());
        }

        let round = 1i32 << sps.log2_max_poc_lsb;
        let low = s.poc_lsb as i32;
        let (last_low, last_high) = (self.last_order & (round - 1), self.last_order & !(round - 1));
        let high = match low - last_low {
            _ if is_begin => 0,
            d if d <= -round / 2 => last_high.wrapping_add(round),
            d if d > round / 2 => last_high.wrapping_sub(round),
            _ => last_high,
        };
        let order = high.wrapping_add(low);
        if nal.temporal_id == 0 && !kind.is_rasl() && !kind.is_radl() && !kind.is_sub_layer_non_ref() {
            self.last_order = order;
        }

        let wanted = if is_begin {
            while self.show_one(out) {}
            self.kept.clear();
            Wanted::default()
        } else {
            self.choose(&sps, &s, order)?
        };
        self.tidy();
        let most = sps.ordering[usize::from(sps.max_sub_layers_minus1).min(7)].max_dec_pic_buffering_minus1;
        let form = Form { width: sps.width, height: sps.height, places: most.min(16) as u8 + 2, is_deep: deep.0 == 10 };
        if self.form != Some(form) {
            if !is_begin {
                return Err("a kép mérete menet közben változik".into());
            }
            self.form = Some(form);
            out.push(Step::Form(form));
        }
        self.fresh = false;
        self.active = Some(sps.clone());
        let (w, h) = sps.output_size();
        self.seen = [2 * sps.conf_win[0], 2 * sps.conf_win[2], w, h];
        self.make_room(&sps, true, out);
        let is_free = |p: &u8| !self.kept.iter().any(|k| k.place == *p);
        let target = (0..form.places).find(is_free).ok_or("túl sok H.265-kép")?;

        let named = if kind.is_idr() || s.short_term_ref_pic_set_sps_flag {
            (0, 0)
        } else {
            (named_by_other(&sps, &pps, nal, &raw)?, s.st_rps_bits)
        };
        let about = self.about(&sps, &pps, kind, (order, target), &wanted, named);
        let default = ScalingList::default();
        let list = pps.scaling_list.as_ref().or(sps.scaling_list.as_ref()).unwrap_or(&default);
        let weights = sps.scaling_list_enabled.then(|| weights(list));
        for k in self.kept.iter_mut().filter_map(|k| k.waits.as_mut()) {
            k.1 += 1;
        }
        let waits = s.pic_output_flag.then_some((pts, 0));
        self.kept.push(Kept { place: target, order, need: Need::Soon, waits });
        let from = [wanted.before, wanted.after, wanted.long].concat();
        Ok(Some(Job { target, from, about, weights, ..Job::default() }))
    }

    /// `DXVA_PicParams_HEVC`
    fn about(
        &mut self,
        s: &Sps,
        p: &Pps,
        kind: NalType,
        (order, target): (i32, u8),
        wanted: &Wanted,
        named: (u32, u32),
    ) -> Vec<u8> {
        let on = u32::from;
        let one = |v: u32| v.saturating_sub(1);
        let mut f = Form8::default();
        f.u16(s.pic_width_in_min_cbs).u16(s.pic_height_in_min_cbs);
        f.u16(pack(&[
            (s.chroma_format_idc.into(), 2),
            (0, 1),
            (u32::from(s.bit_depth_luma) - 8, 3),
            (u32::from(s.bit_depth_chroma) - 8, 3),
            (u32::from(s.log2_max_poc_lsb) - 4, 4),
        ]));
        f.u8(target);
        let o = &s.ordering[usize::from(s.max_sub_layers_minus1).min(7)];
        f.u8(o.max_dec_pic_buffering_minus1 as u8);
        f.u8(s.log2_min_cb_size - 3).u8(s.log2_ctb_size - s.log2_min_cb_size);
        f.u8(s.log2_min_tb_size - 2).u8(s.log2_max_tb_size - s.log2_min_tb_size);
        f.u8(s.max_transform_hierarchy_depth_inter).u8(s.max_transform_hierarchy_depth_intra);
        f.u8(s.st_rps.len() as u8).u8(s.lt_ref_pics.len() as u8);
        f.u8(p.num_ref_idx_l0_default_active.saturating_sub(1)).u8(p.num_ref_idx_l1_default_active.saturating_sub(1));
        f.i8(p.init_qp - 26);
        f.u8(named.0 as u8).u16(named.1).u16(0);
        let raw = |v: u8, least: u8| if s.pcm_enabled { u32::from(v.saturating_sub(least)) } else { 0 };
        f.u32(pack(&[
            (on(s.scaling_list_enabled), 1),
            (on(s.amp_enabled), 1),
            (on(s.sao_enabled), 1),
            (on(s.pcm_enabled), 1),
            (raw(s.pcm_bit_depth_luma, 1), 4),
            (raw(s.pcm_bit_depth_chroma, 1), 4),
            (raw(s.log2_min_pcm_cb_size, 3), 2),
            (raw(s.log2_max_pcm_cb_size, s.log2_min_pcm_cb_size), 2),
            (on(s.pcm_enabled && s.pcm_loop_filter_disabled), 1),
            (on(s.long_term_ref_pics_present), 1),
            (on(s.temporal_mvp_enabled), 1),
            (on(s.strong_intra_smoothing_enabled), 1),
            (on(p.dependent_slice_segments_enabled), 1),
            (on(p.output_flag_present), 1),
            (p.num_extra_slice_header_bits.into(), 3),
            (on(p.sign_data_hiding_enabled), 1),
            (on(p.cabac_init_present), 1),
        ]));
        let own_tiles = p.tiles_enabled && !p.uniform_spacing;
        f.u32(pack(&[
            (on(p.constrained_intra_pred), 1),
            (on(p.transform_skip_enabled), 1),
            (on(p.cu_qp_delta_enabled), 1),
            (on(p.slice_chroma_qp_offsets_present), 1),
            (on(p.weighted_pred), 1),
            (on(p.weighted_bipred), 1),
            (on(p.transquant_bypass_enabled), 1),
            (on(p.tiles_enabled), 1),
            (on(p.entropy_coding_sync_enabled), 1),
            (on(p.tiles_enabled && p.uniform_spacing), 1),
            (on(p.tiles_enabled && p.loop_filter_across_tiles_enabled), 1),
            (on(p.loop_filter_across_slices_enabled), 1),
            (on(p.deblocking_filter_override_enabled), 1),
            (on(p.deblocking_filter_disabled), 1),
            (on(p.lists_modification_present), 1),
            (on(p.slice_segment_header_extension_present), 1),
            (on(kind.is_irap()), 1),
            (on(kind.is_idr()), 1),
            (on(kind.is_irap()), 1),
        ]));
        f.i8(p.cb_qp_offset).i8(p.cr_qp_offset);
        let tiles = |n: u32| if p.tiles_enabled { one(n) as u8 } else { 0 };
        f.u8(tiles(p.num_tile_columns)).u8(tiles(p.num_tile_rows));
        for (sizes, most) in [(&p.column_widths, 19), (&p.row_heights, 21)] {
            (0..most).for_each(|i| {
                f.u16(sizes.get(i).filter(|_| own_tiles).map_or(0, |v| one(*v)));
            });
        }
        f.u8(p.diff_cu_qp_delta_depth).i8(p.beta_offset_div2).i8(p.tc_offset_div2);
        f.u8(p.log2_parallel_merge_level.saturating_sub(2)).i32(order);
        let kept: Vec<_> = self.kept.iter().filter(|k| k.need != Need::Nobody).take(15).collect();
        let entry = |k: &Kept| k.place | if k.need == Need::Long { 0x80 } else { 0 };
        (0..15).for_each(|i| {
            f.u8(kept.get(i).map_or(0xFF, |k| entry(k)));
        });
        f.u8(0);
        (0..15).for_each(|i| {
            f.i32(kept.get(i).map_or(0, |k| k.order));
        });
        for list in [&wanted.before, &wanted.after, &wanted.long] {
            let at = |p: &u8| kept.iter().position(|k| k.place == *p).map_or(0xFF, |i| i as u8);
            (0..8).for_each(|i| {
                f.u8(list.get(i).map_or(0xFF, at));
            });
        }
        self.count += 1;
        f.u16(0).u16(0).u32(self.count);
        f.0
    }

    fn end(&mut self, job: &mut Option<Job>, out: &mut Vec<Step>) {
        if let Some(j) = job.take() {
            out.push(Step::Decode(Box::new(j)));
            if let Some(s) = self.active.clone() {
                self.make_room(&s, false, out);
            }
        }
    }
}

impl Front for H265 {
    fn feed(&mut self, pts: i64, sample: &[u8]) -> Result<Vec<Step>, String> {
        let mut out = Vec::new();
        let mut job: Option<Job> = None;
        for unit in split_annex_b(sample) {
            let Some(nal) = NalHeader::parse(unit).filter(|n| n.layer_id == 0) else { continue };
            let body = &unit[2..];
            match nal.nal_type {
                NalType::Sps => {
                    let s = parse_sps(&unescape(body).data).map_err(|e| format!("H.265: {e}"))?;
                    let at = self.sps.get_mut(usize::from(s.id)).ok_or("hibás H.265")?;
                    *at = Some(Arc::new(s));
                }
                NalType::Pps => {
                    let p = parse_pps(&unescape(body).data).map_err(|e| format!("H.265: {e}"))?;
                    let at = self.pps.get_mut(usize::from(p.id)).ok_or("hibás H.265")?;
                    *at = Some(Arc::new(p));
                }
                NalType::Eos | NalType::Eob => {
                    self.end(&mut job, &mut out);
                    self.fresh = true;
                }
                k if k.is_vcl() && k.id() < 22 => {
                    let is_first = body.first().is_some_and(|b| b & 0x80 != 0);
                    if is_first {
                        self.end(&mut job, &mut out);
                        job = self.begin(pts, &nal, body, &mut out)?;
                    }
                    if let Some(j) = &mut job {
                        let mut f = Form8(std::mem::take(&mut j.parts));
                        f.u32(j.data.len() as u32).u32(unit.len() as u32 + 3).u16(0);
                        j.parts = f.0;
                        j.data.extend([0, 0, 1]);
                        j.data.extend_from_slice(unit);
                    }
                }
                _ => {}
            }
        }
        self.end(&mut job, &mut out);
        Ok(out)
    }

    fn finish(&mut self) -> Vec<Step> {
        let mut out = Vec::new();
        while self.show_one(&mut out) {}
        self.kept.clear();
        self.fresh = true;
        out
    }

    fn reset(&mut self) {
        self.kept.clear();
        self.fresh = true;
    }
}
