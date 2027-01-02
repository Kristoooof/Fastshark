//! The samples of one track that are here, in the order they are decoded.

use super::{Codec, Sample, Track};
use fastshark_js::gauge::Gauge;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;

/// Samples this far apart still belong together.
const GAP: i64 = 120_000;

/// What is loaded of all films of the process, in bytes.
pub static FILMS: AtomicUsize = AtomicUsize::new(0);

pub struct TrackBuffer {
    /// What decoders need, for each quality that was added. Samples have the
    /// place in here as their `track`.
    pub infos: Vec<Track>,
    is_video: bool,
    samples: BTreeMap<i64, Sample>,
    bytes: usize,
    gauge: Gauge,
    /// Changes with everything that is added or taken away.
    pub version: u64,
    ranges: (u64, Vec<(i64, i64)>),
    /// Up to where the samples reach that arrive one after the other now.
    group: Option<(i64, i64)>,
}

impl TrackBuffer {
    pub fn new(info: Track) -> TrackBuffer {
        let is_video = info.codec.is_video();
        TrackBuffer {
            infos: vec![info],
            is_video,
            samples: BTreeMap::new(),
            bytes: 0,
            gauge: Gauge::new(&FILMS),
            version: 1,
            ranges: (0, Vec::new()),
            group: None,
        }
    }

    /// Samples from now on are of this kind. Returns their number.
    pub fn switch(&mut self, t: Track) -> u64 {
        let old = self.infos.iter().position(|i| *i == t);
        old.unwrap_or_else(|| {
            self.infos.push(t);
            self.infos.len() - 1
        }) as u64
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The next sample does not follow the last one.
    pub fn new_group(&mut self) {
        self.group = None;
    }

    /// Adds a sample in place of those that are shown at the same time.
    pub fn insert(&mut self, s: Sample) {
        let end = s.pts + s.duration;
        let gone = match self.group {
            // Far away or back in time: something new begins.
            Some((dts, top)) if s.dts >= dts && s.dts - dts < 10_000_000 => (top.min(end), end),
            _ => (s.pts, end),
        };
        let top = match self.group {
            Some((dts, top)) if s.dts >= dts => top.max(end),
            _ => end,
        };
        self.cut(gone.0, gone.1);
        self.group = Some((s.dts, top));
        self.bytes += s.data.len() + size_of::<Sample>();
        // Two may be decoded at the same time on paper.
        let mut dts = s.dts;
        while self.samples.get(&dts).is_some_and(|o| o.pts != s.pts) {
            dts += 1;
        }
        if let Some(old) = self.samples.insert(dts, s) {
            self.bytes -= old.data.len() + size_of::<Sample>();
        }
        self.gauge.set(self.bytes);
        self.version += 1;
    }

    /// Takes away what is shown between two times, and what needs that.
    pub fn cut(&mut self, from: i64, to: i64) {
        // Pictures are shown at most some seconds after they are decoded.
        let near = self.samples.range(from.saturating_sub(5_000_000)..to);
        let mut all: Vec<i64> = near.filter(|(_, s)| s.pts >= from && s.pts < to).map(|(k, _)| *k).collect();
        if self.is_video {
            let mut last = i64::MIN;
            for k in all.clone() {
                if k < last {
                    continue;
                }
                for (n, _) in self.samples.range(k + 1..).take_while(|(_, s)| !s.key) {
                    all.push(*n);
                    last = *n;
                }
            }
        }
        for k in all {
            if let Some(s) = self.samples.remove(&k) {
                self.bytes -= s.data.len() + size_of::<Sample>();
                self.version += 1;
            }
        }
        self.gauge.set(self.bytes);
    }

    /// Where a decoder has to begin to show this moment.
    pub fn start_for(&self, time: i64) -> Option<i64> {
        let before = self.samples.range(..=time).rev().find(|(_, s)| s.key && s.pts <= time);
        let (k, s) = before.or_else(|| self.samples.iter().find(|(_, s)| s.key))?;
        // Nothing here reaches so far.
        let (from, to) = self.range_at(s.pts)?;
        (time < to && time + GAP >= from).then_some(*k)
    }

    /// The sample at this place in the order, or the next one.
    pub fn at_or_after(&self, dts: i64) -> Option<(i64, &Sample)> {
        self.samples.range(dts..).next().map(|(k, s)| (*k, s))
    }

    /// The first key at or after this place.
    pub fn next_key(&self, dts: i64) -> Option<(i64, &Sample)> {
        self.samples.range(dts..).find(|(_, s)| s.key).map(|(k, s)| (*k, s))
    }

    /// How many samples there are from one place up to another.
    pub fn count(&self, from: i64, to: i64) -> usize {
        self.samples.range(from..to).count()
    }

    /// Whether no other picture needs this one, so that it can be left out.
    pub fn is_spare(&self, s: &Sample) -> bool {
        if s.lock.is_some() {
            return false;
        }
        let info = self.infos.get(s.track as usize).filter(|t| t.codec == Codec::H264);
        let Some(size) = info.and_then(|t| t.setup.get(4)).map(|b| usize::from(b & 3) + 1) else { return false };
        let (mut rest, mut seen) = (&s.data[..], false);
        while rest.len() > size {
            let n = rest[..size].iter().fold(0, |n, b| n << 8 | usize::from(*b));
            let head = rest[size];
            // Parts of the picture say how much others depend on them.
            if (1..=5).contains(&(head & 31)) {
                if head & 0x60 != 0 {
                    return false;
                }
                seen = true;
            }
            rest = rest.get(size.saturating_add(n)..).unwrap_or_default();
        }
        seen
    }

    fn range_at(&self, time: i64) -> Option<(i64, i64)> {
        if self.ranges.0 == self.version {
            return self.ranges.1.iter().find(|r| r.0 <= time && time < r.1).copied();
        }
        // Without the finished list, only what is around.
        let mut to = time;
        for (_, s) in self.samples.range(time.saturating_sub(5_000_000)..) {
            if s.pts > to + GAP && s.dts > to + GAP {
                break;
            }
            to = to.max(s.pts + s.duration);
        }
        Some((time, to))
    }

    /// The times for which everything is here.
    pub fn ranges(&mut self) -> &[(i64, i64)] {
        if self.ranges.0 != self.version {
            let mut all: Vec<(i64, i64)> = self.samples.values().map(|s| (s.pts, s.pts + s.duration)).collect();
            all.sort_unstable();
            let mut out: Vec<(i64, i64)> = Vec::new();
            for (a, b) in all {
                match out.last_mut() {
                    Some(l) if a <= l.1 + GAP => l.1 = l.1.max(b),
                    _ => out.push((a, b)),
                }
            }
            self.ranges = (self.version, out);
        }
        &self.ranges.1
    }

    /// Up to where one can play from here without a break.
    pub fn end_at(&mut self, time: i64) -> Option<i64> {
        self.ranges().iter().find(|r| r.0 <= time + GAP && time < r.1).map(|r| r.1)
    }

    /// Makes room: first what was played long ago, then what comes last.
    pub fn evict(&mut self, now: i64, limit: usize) {
        while self.bytes > limit {
            let Some((first, s)) = self.samples.iter().next() else { return };
            let _ = first;
            if s.pts + s.duration > now - 5_000_000 {
                break;
            }
            // A key goes together with those that need it.
            let next = self.samples.iter().skip(1).find(|(_, s)| s.key).map(|(_, s)| s.pts);
            let from = s.pts.min(s.dts);
            match next {
                Some(n) if n < now - 5_000_000 => self.cut(from, n.max(from + 1)),
                _ => break,
            }
        }
    }
}

/// What all of these have in common.
pub fn common(a: &[(i64, i64)], b: &[(i64, i64)]) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            let (from, to) = (x.0.max(y.0), x.1.min(y.1));
            if from < to {
                out.push((from, to));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::Colors;
    use super::*;

    fn track() -> TrackBuffer {
        TrackBuffer::new(Track {
            id: 1,
            codec: Codec::H264,
            setup: Default::default(),
            size: (1, 1),
            shown: (1, 1),
            colors: Colors::default(),
        })
    }

    /// Ten pictures a second, a key every second; `mark` tells the source.
    fn fill(t: &mut TrackBuffer, from: i64, to: i64, mark: u8) {
        t.new_group();
        for i in from * 10..to * 10 {
            let pts = i * 100_000;
            t.insert(Sample {
                track: 1,
                dts: pts,
                pts,
                duration: 100_000,
                key: i % 10 == 0,
                data: vec![mark; 10].into(),
                lock: None,
            });
        }
    }

    #[test]
    fn new_samples_replace_old_ones() {
        let mut t = track();
        fill(&mut t, 0, 3, 1);
        fill(&mut t, 5, 6, 1);
        assert_eq!(t.ranges(), [(0, 3_000_000), (5_000_000, 6_000_000)]);
        fill(&mut t, 1, 2, 2);
        let marks: Vec<u8> = t.samples.values().map(|s| s.data[0]).collect();
        assert_eq!((marks[9], marks[10], marks[19], marks[20], marks.len()), (1, 2, 2, 1, 40));
        fill(&mut t, 3, 5, 3);
        assert_eq!(t.ranges(), [(0, 6_000_000)]);
        assert_eq!(t.end_at(2_500_000), Some(6_000_000));
    }

    #[test]
    fn pictures_that_nobody_needs() {
        let mut t = track();
        t.infos[0].setup = vec![1, 77, 0, 31, 0xFF].into();
        let spare = |data: &[u8]| {
            let data = data.to_vec().into();
            t.is_spare(&Sample { track: 0, dts: 0, pts: 0, duration: 1, key: false, data, lock: None })
        };
        assert!(spare(&[0, 0, 0, 2, 0x06, 9, 0, 0, 0, 2, 0x01, 9]));
        assert!(!spare(&[0, 0, 0, 2, 0x01, 9, 0, 0, 0, 2, 0x41, 9]));
        assert!(!spare(&[0, 0, 0, 2, 0x65, 9]) && !spare(&[0, 0, 0, 2, 0x06, 9]));
        // What is broken does no harm.
        assert!(!spare(&[]) && !spare(&[255; 3]) && spare(&[255, 255, 255, 255, 1]) && !spare(&[0; 40]));
    }

    #[test]
    fn cutting_takes_what_depends_on_it() {
        let mut t = track();
        fill(&mut t, 0, 3, 1);
        t.cut(500_000, 600_000);
        assert_eq!(t.ranges(), [(0, 500_000), (1_000_000, 3_000_000)]);
        assert_eq!((t.start_for(300_000), t.start_for(700_000)), (Some(0), None));
        assert_eq!((t.start_for(1_950_000), t.start_for(9_000_000)), (Some(1_000_000), None));
        t.evict(20_000_000, 0);
        assert_eq!(t.ranges(), [(2_000_000, 3_000_000)]);
        t.cut(0, i64::MAX);
        assert_eq!(t.bytes(), 0);
    }
}
