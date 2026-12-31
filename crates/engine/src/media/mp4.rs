//! MP4, whole or in fragments.

use super::locks::{Lock, Scheme};
use super::{Broken, Codec, Colors, Part, Sample, Track, micros};
use bytes::{Bytes, BytesMut};
use std::collections::VecDeque;
use std::sync::Arc;

/// Boxes other than the pictures themselves are never this large.
const MAX_BOX: u64 = 64 << 20;
const MAX_SAMPLES: usize = 4 << 20;

/// Reads numbers; everything past the end is an error.
#[derive(Clone, Copy)]
pub(super) struct Bits<'a>(pub(super) &'a [u8]);

impl<'a> Bits<'a> {
    pub(super) fn take(&mut self, n: usize) -> Result<&'a [u8], Broken> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Broken)?;
        self.0 = b;
        Ok(a)
    }
    pub(super) fn u8(&mut self) -> Result<u8, Broken> {
        Ok(self.take(1)?[0])
    }
    pub(super) fn u16(&mut self) -> Result<u16, Broken> {
        Ok(u16::from_be_bytes(*self.take(2)?.first_chunk().ok_or(Broken)?))
    }
    pub(super) fn u32(&mut self) -> Result<u32, Broken> {
        Ok(u32::from_be_bytes(*self.take(4)?.first_chunk().ok_or(Broken)?))
    }
    pub(super) fn u64(&mut self) -> Result<u64, Broken> {
        Ok(u64::from_be_bytes(*self.take(8)?.first_chunk().ok_or(Broken)?))
    }
    /// Version and flags at the start of many boxes.
    pub(super) fn version(&mut self) -> Result<(u8, u32), Broken> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0xFF_FFFF))
    }
    /// 64 bits in later versions.
    pub(super) fn long(&mut self, version: u8) -> Result<u64, Broken> {
        if version == 0 { Ok(self.u32()?.into()) } else { self.u64() }
    }
    /// The next box: its name and content.
    pub(super) fn next(&mut self) -> Option<([u8; 4], Bits<'a>)> {
        let (size, name, head) = head(self.0)?;
        let size = if size == 0 { self.0.len() } else { usize::try_from(size).ok()? };
        let whole = self.0.get(..size)?;
        self.0 = &self.0[size..];
        Some((name, Bits(whole.get(head..)?)))
    }
    pub(super) fn boxes(mut self) -> impl Iterator<Item = ([u8; 4], Bits<'a>)> {
        std::iter::from_fn(move || self.next())
    }
    pub(super) fn find(self, name: &[u8; 4]) -> Option<Bits<'a>> {
        self.boxes().find(|(n, _)| n == name).map(|(_, b)| b)
    }
    pub(super) fn path(self, names: &[&[u8; 4]]) -> Option<Bits<'a>> {
        names.iter().try_fold(self, |b, n| b.find(n))
    }
}

/// Size (0: up to the end), name and length of the head of a box.
fn head(b: &[u8]) -> Option<(u64, [u8; 4], usize)> {
    let size = u32::from_be_bytes(*b.first_chunk()?);
    let name = *b.get(4..)?.first_chunk()?;
    match size {
        1 => {
            let size = u64::from_be_bytes(*b.get(8..)?.first_chunk()?);
            (size >= 16).then_some((size, name, 16))
        }
        0 => Some((0, name, 8)),
        s => (s >= 8).then_some((s.into(), name, 8)),
    }
}

struct Info {
    id: u32,
    scale: u32,
    /// Starts that much later or earlier than its numbers say, in its scale.
    shift: i64,
    known: bool,
    /// For samples that do not say it themselves.
    duration: u32,
    size: u32,
    flags: u32,
    /// Where the next fragment begins if it does not say so.
    next: i64,
    /// How samples of each description are locked, and the usual description.
    locks: Vec<Option<Tenc>>,
    entry: u32,
    /// Other rules for some of them.
    groups: Vec<Option<Tenc>>,
}

/// How a track is locked.
#[derive(Clone, Debug, PartialEq)]
struct Tenc {
    scheme: Scheme,
    key: Vec<u8>,
    /// Bytes that each sample has for itself.
    own: usize,
    /// The same for all.
    same: Option<[u8; 16]>,
}

/// Where a sample lies in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub track: u32,
    pub at: u64,
    pub size: u32,
    pub dts: i64,
    pub pts: i64,
    pub duration: i64,
    pub key: bool,
    pub lock: Option<Arc<Lock>>,
}

#[derive(Default)]
pub struct Reader {
    /// What has arrived and is still needed, and its place in the file.
    buffer: BytesMut,
    at: u64,
    /// Bytes to go over without a look.
    skip: u64,
    tracks: Vec<Info>,
    /// Samples whose bytes have not arrived, by their place.
    waiting: VecDeque<Place>,
    /// Inside of the bytes of samples, up to here.
    data_until: u64,
    /// All samples, if the beginning lists them.
    index: Vec<Place>,
    /// Where the current fragment began.
    fragment: u64,
    /// Only the list of samples is wanted, not what they hold.
    pub list_only: bool,
}

impl Reader {
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.waiting.clear();
        (self.skip, self.data_until) = (0, self.at);
    }

    /// Samples of a file that is not in fragments, by time.
    pub fn take_index(&mut self) -> Vec<Place> {
        std::mem::take(&mut self.index)
    }

    /// The place in the file from which the next bytes are needed.
    pub fn wants(&self) -> u64 {
        (self.at + self.buffer.len() as u64).saturating_add(self.skip)
    }

    /// The next bytes come from there.
    pub fn jump(&mut self, to: u64) {
        self.reset();
        (self.at, self.data_until) = (to, 0);
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Part>) -> Result<(), Broken> {
        self.buffer.extend_from_slice(bytes);
        loop {
            if self.skip > 0 {
                let n = self.skip.min(self.buffer.len() as u64) as usize;
                self.drop_front(n);
                self.skip -= n as u64;
                if self.skip > 0 {
                    return Ok(());
                }
            }
            if self.at < self.data_until {
                if !self.samples(out) {
                    return Ok(());
                }
                continue;
            }
            let Some((size, name, head)) = head(&self.buffer) else {
                return if self.buffer.len() >= 16 { Err(Broken) } else { Ok(()) };
            };
            if !name.iter().all(|c| (0x20..0x7F).contains(c) || *c == 0xA9) {
                return Err(Broken);
            }
            match &name {
                b"mdat" => {
                    let end = if size == 0 { u64::MAX } else { self.at.saturating_add(size) };
                    self.drop_front(head);
                    self.data_until = end;
                }
                b"moov" | b"moof" => {
                    if size == 0 || size > MAX_BOX {
                        return Err(Broken);
                    }
                    if (self.buffer.len() as u64) < size {
                        return Ok(());
                    }
                    let start = self.at;
                    let whole = self.take_front(size as usize);
                    let inside = Bits(&whole[head..]);
                    if &name == b"moov" {
                        self.beginning(inside, out)?;
                    } else {
                        self.fragment = start;
                        self.fragment(inside, &whole, out)?;
                    }
                }
                _ if size == 0 => return Ok(()),
                _ => self.skip = size,
            }
        }
    }

    fn drop_front(&mut self, n: usize) {
        self.take_front(n);
    }

    fn take_front(&mut self, n: usize) -> Bytes {
        self.at += n as u64;
        self.buffer.split_to(n).freeze()
    }

    /// Hands out samples that are complete. Returns whether there is more to do
    /// with what is here.
    fn samples(&mut self, out: &mut Vec<Part>) -> bool {
        while let Some(p) = self.waiting.front().filter(|p| p.at < self.data_until) {
            if p.at < self.at {
                // Before what is still here: only broken files have this.
                self.waiting.pop_front();
                continue;
            }
            let ahead = p.at - self.at;
            let have = self.buffer.len() as u64;
            if ahead > 0 {
                let n = ahead.min(have);
                self.drop_front(n as usize);
                if n < ahead {
                    return false;
                }
                continue;
            }
            if have < u64::from(p.size) {
                return false;
            }
            let p = self.waiting.pop_front().unwrap_or_else(|| unreachable!("just seen"));
            let data = self.take_front(p.size as usize);
            out.push(Part::Sample(p.with(data)));
        }
        if self.at < self.data_until {
            // Nobody wants the rest.
            let rest = self.data_until - self.at;
            self.data_until = self.at;
            if rest > u64::MAX / 2 {
                self.skip = u64::MAX;
            } else {
                self.skip = rest;
            }
        }
        true
    }

    fn beginning(&mut self, moov: Bits, out: &mut Vec<Part>) -> Result<(), Broken> {
        let mut scale = 0;
        let mut duration = None;
        if let Some(mut b) = moov.find(b"mvhd") {
            let v = b.version()?.0;
            b.take(if v == 0 { 8 } else { 16 })?;
            scale = b.u32()?;
            let d = b.long(v)?;
            let unknown = if v == 0 { u32::MAX.into() } else { u64::MAX };
            duration = (d > 0 && d != unknown).then(|| micros(d.min(i64::MAX as u64) as i64, scale));
        }
        let mut tracks = Vec::new();
        self.tracks.clear();
        self.index.clear();
        for (_, t) in moov.boxes().filter(|(n, _)| n == b"trak") {
            let mut b = t.find(b"tkhd").ok_or(Broken)?;
            let v = b.version()?.0;
            b.take(if v == 0 { 8 } else { 16 })?;
            let id = b.u32()?;
            let mut b = t.path(&[b"mdia", b"mdhd"]).ok_or(Broken)?;
            let v = b.version()?.0;
            b.take(if v == 0 { 8 } else { 16 })?;
            let own_scale = b.u32()?;
            let length = b.long(v)?;
            let table = t.path(&[b"mdia", b"minf", b"stbl"]).ok_or(Broken)?;
            let track = table.find(b"stsd").and_then(|b| entry(b, id).ok().flatten());
            let locks = table.find(b"stsd").map(locks).unwrap_or_default();
            // Nothing says how each sample is locked.
            let track = track.filter(|_| {
                let is_open = |l: &Option<Tenc>| l.as_ref().is_none_or(|l| l.same.is_some());
                locks.iter().all(is_open) || moov.find(b"mvex").is_some()
            });
            let mut info = Info {
                id,
                scale: own_scale,
                shift: t.path(&[b"edts", b"elst"]).and_then(|b| edit(b, scale, own_scale).ok()).unwrap_or(0),
                known: track.is_some(),
                duration: 0,
                size: 0,
                flags: 0,
                next: 0,
                locks,
                entry: 1,
                groups: groups(table),
            };
            for (_, mut b) in moov.find(b"mvex").into_iter().flat_map(Bits::boxes).filter(|(n, _)| n == b"trex") {
                b.version()?;
                if b.u32()? == id {
                    info.entry = b.u32()?;
                    (info.duration, info.size, info.flags) = (b.u32()?, b.u32()?, b.u32()?);
                }
            }
            if let Some(track) = track {
                if duration.is_none() && length > 0 && length < u32::MAX.into() {
                    duration = Some(micros(length as i64, own_scale));
                }
                tracks.push(track);
                self.index.extend(list(table, &info)?);
            }
            self.tracks.push(info);
        }
        if tracks.is_empty() {
            return Err(Broken);
        }
        self.index.sort_by_key(|p| p.dts);
        // The lists are in the order of the file when everything comes at once.
        let mut all = if self.list_only { Vec::new() } else { self.index.clone() };
        all.sort_by_key(|p| p.at);
        self.waiting = all.into();
        out.push(Part::Start { tracks, duration });
        about_keys(moov, out);
        Ok(())
    }

    fn fragment(&mut self, moof: Bits, whole: &[u8], out: &mut Vec<Part>) -> Result<(), Broken> {
        about_keys(moof, out);
        let mut new: Vec<Place> = Vec::new();
        for (_, traf) in moof.boxes().filter(|(n, _)| n == b"traf") {
            let mut b = traf.find(b"tfhd").ok_or(Broken)?;
            let flags = b.version()?.1;
            let id = b.u32()?;
            let Some(info) = self.tracks.iter_mut().find(|t| t.id == id) else { continue };
            let base = if flags & 1 != 0 { b.u64()? } else { self.fragment };
            let entry = if flags & 2 != 0 { b.u32()? } else { info.entry };
            let duration = if flags & 8 != 0 { b.u32()? } else { info.duration };
            let size = if flags & 0x10 != 0 { b.u32()? } else { info.size };
            let usual = if flags & 0x20 != 0 { b.u32()? } else { info.flags };
            let mut dts = match traf.find(b"tfdt") {
                Some(mut b) => {
                    let v = b.version()?.0;
                    b.long(v)?.min(i64::MAX as u64 / 4) as i64
                }
                None => info.next,
            };
            let usual_lock = info.locks.get((entry as usize).wrapping_sub(1)).or(info.locks.first()).cloned().flatten();
            let ahead = base.checked_sub(self.fragment).and_then(|n| usize::try_from(n).ok());
            let mut locks = Locks::new(usual_lock, &info.groups, traf, whole, ahead);
            let mut at = base;
            for (_, mut b) in traf.boxes().filter(|(n, _)| n == b"trun") {
                let (version, flags) = b.version()?;
                let count = b.u32()?;
                if flags & 1 != 0 {
                    at = base.checked_add_signed((b.u32()? as i32).into()).ok_or(Broken)?;
                }
                let first = if flags & 4 != 0 { Some(b.u32()?) } else { None };
                if count as usize > MAX_SAMPLES || new.len() > MAX_SAMPLES {
                    return Err(Broken);
                }
                for i in 0..count {
                    let duration = if flags & 0x100 != 0 { b.u32()? } else { duration };
                    let size = if flags & 0x200 != 0 { b.u32()? } else { size };
                    let own = if flags & 0x400 != 0 { b.u32()? } else { usual };
                    let own = first.filter(|_| i == 0).unwrap_or(own);
                    let offset = match (flags & 0x800 != 0, version) {
                        (false, _) => 0,
                        (true, 0) => b.u32()?.into(),
                        (true, _) => i64::from(b.u32()? as i32),
                    };
                    let lock = locks.next()?;
                    if info.known {
                        new.push(Place {
                            lock,
                            track: id,
                            at,
                            size,
                            dts: micros(dts + info.shift, info.scale),
                            pts: micros(dts + offset + info.shift, info.scale),
                            duration: micros(duration.into(), info.scale),
                            // "Depends on others", or "is no sync sample".
                            key: own & 0x1_0000 == 0,
                        });
                    }
                    at = at.saturating_add(size.into());
                    dts += i64::from(duration);
                    if count > 100_000 && b.0.is_empty() && flags & 0xF00 != 0 {
                        return Err(Broken);
                    }
                }
            }
            info.next = dts;
        }
        new.sort_by_key(|p| p.at);
        self.waiting.extend(new);
        Ok(())
    }
}

impl Place {
    pub fn with(self, data: Bytes) -> Sample {
        let Place { track, dts, pts, duration, key, lock, .. } = self;
        Sample { track: track.into(), dts, pts, duration, key, data, lock }
    }
}

/// The start of an edit list: what to leave out or to wait for.
fn edit(mut b: Bits, movie: u32, own: u32) -> Result<i64, Broken> {
    let v = b.version()?.0;
    let mut wait = 0i64;
    for _ in 0..b.u32()?.min(8) {
        let length = b.long(v)?;
        let from = if v == 0 { i64::from(b.u32()? as i32) } else { b.u64()? as i64 };
        b.u32()?;
        if from >= 0 {
            return Ok(wait - from.min(i64::MAX / 4));
        }
        wait = (i128::from(length) * i128::from(own) / i128::from(movie.max(1))).min(1 << 60) as i64;
    }
    Ok(wait)
}

/// What the file says to those who have the keys.
fn about_keys(b: Bits, out: &mut Vec<Part>) {
    let mut all = Vec::new();
    for (_, b) in b.boxes().filter(|(n, _)| n == b"pssh") {
        all.extend((b.0.len() as u32 + 8).to_be_bytes());
        all.extend(b"pssh");
        all.extend(b.0);
    }
    if !all.is_empty() {
        out.push(Part::Locked("cenc", all.into()));
    }
}

/// Where the locks are described in the description of a track.
fn inside(name: [u8; 4], mut b: Bits) -> Result<Bits, Broken> {
    b.take(8)?;
    if &name == b"encv" {
        b.take(70)?;
        return Ok(b);
    }
    let version = b.u16()?;
    b.take(match version {
        1 => 34,
        2 => 54,
        _ => 18,
    })?;
    Ok(b)
}

/// How samples of each description are locked.
fn locks(mut b: Bits) -> Vec<Option<Tenc>> {
    let one = |(name, b): ([u8; 4], Bits)| {
        let sinf = matches!(&name, b"encv" | b"enca").then(|| inside(name, b).ok()?.find(b"sinf"))??;
        let mut kind = sinf.find(b"schm")?;
        kind.version().ok()?;
        let kind: [u8; 4] = kind.take(4).ok()?.try_into().ok()?;
        let mut t = sinf.path(&[b"schi", b"tenc"])?;
        let version = t.version().ok()?.0;
        t.u8().ok()?;
        let pattern = t.u8().ok()?;
        let scheme = Scheme {
            chained: matches!(&kind, b"cbc1" | b"cbcs"),
            pattern: if version == 0 { (0, 0) } else { (pattern >> 4, pattern & 15) },
            fresh: &kind == b"cbcs",
        };
        tenc(&mut t, scheme).ok().flatten()
    };
    if b.take(8).is_err() {
        return Vec::new();
    }
    b.boxes().take(64).map(one).collect()
}

/// `None` if samples with this rule are not locked.
fn tenc(b: &mut Bits, scheme: Scheme) -> Result<Option<Tenc>, Broken> {
    let (is_locked, own, key) = (b.u8()? != 0, usize::from(b.u8()?), b.take(16)?.to_vec());
    if !is_locked {
        return Ok(None);
    }
    if !matches!(own, 0 | 8 | 16) {
        return Err(Broken);
    }
    let same = if own == 0 {
        let n = usize::from(b.u8()?);
        Some(start_number(b.take(n)?)?)
    } else {
        None
    };
    Ok(Some(Tenc { scheme, key, own, same }))
}

fn start_number(b: &[u8]) -> Result<[u8; 16], Broken> {
    let mut iv = [0; 16];
    iv.get_mut(..b.len()).ok_or(Broken)?.copy_from_slice(b);
    Ok(iv)
}

/// Rules for groups of samples, of a track or of a fragment. The kind of lock is
/// that of the track.
fn groups(b: Bits) -> Vec<Option<Tenc>> {
    let read = |mut b: Bits| -> Result<Vec<Option<Tenc>>, Broken> {
        let version = b.version()?.0;
        b.u32()?;
        let same = if version >= 1 { b.u32()? as usize } else { 0 };
        if version >= 2 {
            b.u32()?;
        }
        let mut all = Vec::new();
        for _ in 0..b.u32()?.min(1000) {
            let n = if version >= 1 && same == 0 { b.u32()? as usize } else { same };
            let mut one = if n > 0 { Bits(b.take(n)?) } else { b };
            one.u8()?;
            let pattern = one.u8()?;
            all.push(tenc(&mut one, Scheme { pattern: (pattern >> 4, pattern & 15), ..Default::default() })?);
        }
        Ok(all)
    };
    let is_ours = |b: &Bits| b.0.get(4..8) == Some(b"seig");
    let found = b.boxes().find(|(n, b)| n == b"sgpd" && is_ours(b));
    found.and_then(|(_, b)| read(b).ok()).unwrap_or_default()
}

/// The locks of the samples of a fragment, one after the other.
struct Locks<'a> {
    usual: Option<Tenc>,
    /// Which rule holds for how many samples.
    runs: Vec<(u32, u32)>,
    of_track: &'a [Option<Tenc>],
    own: Vec<Option<Tenc>>,
    notes: Bits<'a>,
    /// Each note says which parts are open.
    has_parts: bool,
    /// How long the notes are, if they are kept apart.
    sizes: Option<(u8, Bits<'a>)>,
}

impl<'a> Locks<'a> {
    fn new(
        usual: Option<Tenc>,
        of_track: &'a [Option<Tenc>],
        traf: Bits<'a>,
        whole: &'a [u8],
        ahead: Option<usize>,
    ) -> Locks<'a> {
        let mut l = Locks {
            usual,
            runs: Vec::new(),
            of_track,
            own: Vec::new(),
            notes: Bits(&[]),
            has_parts: false,
            sizes: None,
        };
        if l.usual.is_none() && of_track.is_empty() {
            return l;
        }
        l.own = groups(traf);
        let runs = traf.boxes().find(|(n, b)| n == b"sbgp" && b.0.get(4..8) == Some(b"seig"));
        if let Some(b) = runs.and_then(|(_, b)| b.0.get(if b.0[0] == 1 { 16 } else { 12 }..)) {
            let read = |c: &[u8; 8]| {
                let [a, b, c, d, e, f, g, h] = *c;
                (u32::from_be_bytes([a, b, c, d]), u32::from_be_bytes([e, f, g, h]))
            };
            l.runs = b.as_chunks::<8>().0.iter().map(read).collect();
            l.runs.reverse();
        }
        if let Some(mut b) = traf.find(b"senc") {
            if let Ok((_, flags)) = b.version()
                && b.u32().is_ok()
            {
                (l.notes, l.has_parts) = (b, flags & 2 != 0);
            }
            return l;
        }
        let kept_apart = || {
            let (mut sizes, mut place) = (traf.find(b"saiz")?, traf.find(b"saio")?);
            if sizes.version().ok()?.1 & 1 != 0 {
                sizes.take(8).ok()?;
            }
            let same = sizes.u8().ok()?;
            sizes.u32().ok()?;
            let (version, flags) = place.version().ok()?;
            if flags & 1 != 0 {
                place.take(8).ok()?;
            }
            place.u32().ok()?;
            let at = ahead?.checked_add(usize::try_from(place.long(version).ok()?).ok()?)?;
            Some((Bits(whole.get(at..)?), (same, sizes)))
        };
        if let Some((notes, sizes)) = kept_apart() {
            (l.notes, l.sizes) = (notes, Some(sizes));
        }
        l
    }

    fn next(&mut self) -> Result<Option<Arc<Lock>>, Broken> {
        let mut rule = self.usual.as_ref();
        while self.runs.last().is_some_and(|r| r.0 == 0) {
            self.runs.pop();
        }
        if let Some((left, n)) = self.runs.last_mut() {
            *left -= 1;
            let other = match *n {
                0 => None,
                n if n > 0x1_0000 => self.own.get(n as usize - 0x1_0001),
                n => self.of_track.get(n as usize - 1),
            };
            if let Some(o) = other {
                rule = o.as_ref();
            }
        }
        let size = match &mut self.sizes {
            Some((0, all)) => Some(usize::from(all.u8()?)),
            Some((n, _)) => Some(usize::from(*n)),
            None => None,
        };
        let Some(t) = rule else {
            self.notes.take(size.unwrap_or(0).min(self.notes.0.len()))?;
            return Ok(None);
        };
        let iv = match t.same {
            Some(iv) => iv,
            None => start_number(self.notes.take(t.own)?)?,
        };
        let mut parts = Vec::new();
        if size.map_or(self.has_parts, |s| s > t.own) {
            for _ in 0..self.notes.u16()? {
                parts.push((self.notes.u16()?.into(), self.notes.u32()?));
            }
        }
        let scheme = self.usual.as_ref().map_or(t.scheme, |u| Scheme { pattern: t.scheme.pattern, ..u.scheme });
        Ok(Some(Arc::new(Lock { key: t.key.clone(), scheme, iv, parts })))
    }
}

/// Codec and format of a track; `None` if it cannot be played.
fn entry(mut b: Bits, id: u32) -> Result<Option<Track>, Broken> {
    b.version()?;
    b.u32()?;
    let Some((mut name, mut b)) = b.next() else { return Err(Broken) };
    if matches!(&name, b"encv" | b"enca") {
        // Its real name is with the lock.
        let real = inside(name, b)?.path(&[b"sinf", b"frma"]).ok_or(Broken)?;
        name = real.0.try_into().map_err(|_| Broken)?;
    }
    b.take(8)?;
    let (mut codec, size, setup_name): (Codec, (u32, u32), &[u8; 4]) = match &name {
        b"avc1" | b"avc3" | b"hvc1" | b"hev1" | b"vp08" | b"vp09" | b"av01" => {
            b.take(16)?;
            let size = (b.u16()?.into(), b.u16()?.into());
            b.take(50)?;
            match &name {
                b"hvc1" | b"hev1" => (Codec::H265, size, b"hvcC"),
                b"vp08" => (Codec::Vp8, size, b"vpcC"),
                b"vp09" => (Codec::Vp9, size, b"vpcC"),
                b"av01" => (Codec::Av1, size, b"av1C"),
                _ => (Codec::H264, size, b"avcC"),
            }
        }
        b"mp4a" | b"Opus" | b"fLaC" => {
            let version = b.u16()?;
            b.take(6)?;
            let channels = b.u16()?;
            b.take(6)?;
            let rate = b.u32()? >> 16;
            // Old QuickTime files say more.
            b.take(match version {
                1 => 16,
                2 => 36,
                _ => 0,
            })?;
            let size = (rate, channels.into());
            match &name {
                b"Opus" => (Codec::Opus, size, b"dOps"),
                b"fLaC" => (Codec::Flac, size, b"dfLa"),
                _ => (Codec::Aac, size, b"esds"),
            }
        }
        _ => return Ok(None),
    };
    let setup = b.find(setup_name);
    let mut colors = Colors::default();
    let setup = match (codec, setup) {
        (Codec::H264 | Codec::H265, Some(s)) => Bytes::copy_from_slice(s.0),
        (Codec::H264, None) if &name == b"avc3" => Bytes::new(),
        (Codec::H265, None) if &name == b"hev1" => Bytes::new(),
        (Codec::Vp8 | Codec::Vp9, s) => {
            if let Some(mut s) = s {
                s.version()?;
                s.take(2)?;
                let more = s.u8()?;
                s.u8()?;
                colors = Colors { transfer: Some(s.u8()?), matrix: Some(s.u8()?), full: more & 1 != 0 };
            }
            Bytes::new()
        }
        // Four bytes that repeat what the film says itself.
        (Codec::Av1, s) => s.and_then(|s| s.0.get(4..)).map_or_else(Bytes::new, Bytes::copy_from_slice),
        // Version, and the head of the block with the description.
        (Codec::Flac, Some(mut s)) => {
            s.take(8)?;
            Bytes::copy_from_slice(s.take(34)?)
        }
        (Codec::Aac, Some(mut s)) => {
            s.version()?;
            match sound_setup(s)? {
                Some((Codec::Mp3, _)) => {
                    codec = Codec::Mp3;
                    Bytes::new()
                }
                Some((_, s)) => Bytes::copy_from_slice(s),
                None => return Ok(None),
            }
        }
        // The same as at the start of an Ogg file, in the other byte order.
        (Codec::Opus, Some(mut s)) => {
            s.u8()?;
            let mut out = b"OpusHead\x01".to_vec();
            out.push(s.u8()?);
            out.extend(s.u16()?.to_le_bytes());
            out.extend(s.u32()?.to_le_bytes());
            out.extend(s.u16()?.to_le_bytes());
            out.extend(s.0);
            out.into()
        }
        _ => return Err(Broken),
    };
    if let Some(mut c) = b.find(b"colr")
        && let Ok(b"nclx") = c.take(4)
    {
        c.take(2)?;
        let mut next = || Ok(Some(c.u16()?.min(255) as u8));
        colors = Colors { transfer: next()?, matrix: next()?, full: c.u8()? & 0x80 != 0 };
    }
    let mut shown = size;
    if let Some(mut p) = b.find(b"pasp") {
        let (h, v) = (p.u32()?, p.u32()?);
        if h > 0 && v > 0 && h != v && h < 1 << 16 && v < 1 << 16 {
            shown.0 = (u64::from(size.0) * u64::from(h) / u64::from(v)).min(1 << 16) as u32;
        }
    }
    Ok(Some(Track { id: id.into(), codec, setup, size, shown, colors }))
}

/// Finds the description of the sound among those around it. `None` if it is
/// neither AAC nor MP3.
fn sound_setup(b: Bits<'_>) -> Result<Option<(Codec, &[u8])>, Broken> {
    fn next<'a>(b: &mut Bits<'a>) -> Result<(u8, Bits<'a>), Broken> {
        let tag = b.u8()?;
        let mut n = 0usize;
        for _ in 0..4 {
            let v = b.u8()?;
            n = n << 7 | usize::from(v & 127);
            if v < 128 {
                break;
            }
        }
        Ok((tag, Bits(b.take(n.min(b.0.len()))?)))
    }
    let mut b = b;
    let (3, mut es) = next(&mut b)? else { return Err(Broken) };
    es.u16()?;
    let flags = es.u8()?;
    if flags & 0x80 != 0 {
        es.u16()?;
    }
    if flags & 0x40 != 0 {
        let n = es.u8()?;
        es.take(n.into())?;
    }
    if flags & 0x20 != 0 {
        es.u16()?;
    }
    let (4, mut config) = next(&mut es)? else { return Err(Broken) };
    let kind = config.u8()?;
    config.take(12)?;
    if matches!(kind, 0x69 | 0x6B) {
        return Ok(Some((Codec::Mp3, &[])));
    }
    if !matches!(kind, 0x40 | 0x66 | 0x67 | 0x68) {
        return Ok(None);
    }
    let (5, setup) = next(&mut config)? else { return Err(Broken) };
    Ok(Some((Codec::Aac, setup.0)))
}

/// Samples of a file that lists them all at the beginning.
fn list(table: Bits, t: &Info) -> Result<Vec<Place>, Broken> {
    let open = |name: &[u8; 4]| {
        let mut b = table.find(name)?;
        let version = b.version().ok()?.0;
        Some((version, b))
    };
    // Only those that are all locked in the same way.
    let lock =
        t.locks.first().and_then(Option::as_ref).and_then(|l| {
            Some(Arc::new(Lock { key: l.key.clone(), scheme: l.scheme, iv: l.same?, parts: Vec::new() }))
        });
    let Some((_, mut sizes)) = open(b"stsz") else { return Ok(Vec::new()) };
    let (same, count) = (sizes.u32()?, sizes.u32()? as usize);
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_SAMPLES || same == 0 && sizes.0.len() / 4 < count {
        return Err(Broken);
    }
    let mut chunks: Vec<u64> = Vec::new();
    if let Some((_, mut b)) = open(b"stco") {
        b.u32()?;
        chunks.extend(b.0.as_chunks::<4>().0.iter().map(|c| u64::from(u32::from_be_bytes(*c))));
    } else if let Some((_, mut b)) = open(b"co64") {
        b.u32()?;
        chunks.extend(b.0.as_chunks::<8>().0.iter().map(|c| u64::from_be_bytes(*c)));
    }
    let numbers = |b: &mut Bits| -> Result<Vec<u32>, Broken> {
        b.u32()?;
        Ok(b.0.as_chunks::<4>().0.iter().map(|c| u32::from_be_bytes(*c)).collect())
    };
    let mut groups = numbers(&mut open(b"stsc").ok_or(Broken)?.1)?;
    let steps = numbers(&mut open(b"stts").ok_or(Broken)?.1)?;
    let (later_version, later) = match open(b"ctts") {
        Some((v, mut b)) => (v, numbers(&mut b)?),
        None => (0, Vec::new()),
    };
    let keys = open(b"stss").map(|(_, mut b)| numbers(&mut b)).transpose()?;
    groups.truncate(groups.len() / 3 * 3);

    // Runs of equal values, one after the other.
    let mut steps = steps.as_chunks::<2>().0.iter().flat_map(|[n, v]| std::iter::repeat_n(*v, *n as usize));
    let mut later = later.as_chunks::<2>().0.iter().flat_map(|[n, v]| std::iter::repeat_n(*v, *n as usize));
    let mut out = Vec::with_capacity(count);
    let mut dts = 0i64;
    let mut group = 0;
    let mut key = keys.iter().flatten().peekable();
    for (i, start) in chunks.iter().enumerate() {
        while groups.get(group * 3 + 3).is_some_and(|first| *first as usize <= i + 1) {
            group += 1;
        }
        let n = *groups.get(group * 3 + 1).ok_or(Broken)?;
        let mut at = *start;
        for _ in 0..n {
            if out.len() == count {
                return Ok(out);
            }
            let size = if same > 0 { same } else { sizes.u32()? };
            let step = steps.next().unwrap_or(0);
            let offset = later.next().unwrap_or(0);
            let offset = if later_version == 0 { offset.into() } else { i64::from(offset as i32) };
            let number = out.len() as u32 + 1;
            while key.peek().is_some_and(|k| **k < number) {
                key.next();
            }
            out.push(Place {
                track: t.id,
                at,
                size,
                dts: micros(dts + t.shift, t.scale),
                pts: micros(dts + offset + t.shift, t.scale),
                duration: micros(step.into(), t.scale),
                key: keys.is_none() || key.peek() == Some(&&number),
                lock: lock.clone(),
            });
            at = at.saturating_add(size.into());
            dts += i64::from(step);
        }
    }
    Ok(out)
}
