//! Sound of a call: packets arrive too early, too late or never, and a speaker
//! wants something all the time.

use crate::media::codec::AudioDecoder;
use crate::media::encode::AudioEncoder;
use crate::media::graph::{Cable, Tap};
use crate::media::sound::Frame;
use crate::media::{Codec, Colors, Sample, Track};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
/// How long a packet waits at least for those that were faster.
const SHORTEST: Duration = Duration::from_millis(40);
const LONGEST: Duration = Duration::from_millis(250);

fn frames(n: u64) -> Duration {
    Duration::from_micros(n * 1_000_000 / u64::from(RATE))
}

/// What comes from the other side.
pub struct Ear {
    cable: Arc<Cable>,
    decoder: AudioDecoder,
    waiting: BTreeMap<u64, Arc<[u8]>>,
    /// When which frame is played.
    clock: Option<(Instant, u64)>,
    delay: Duration,
    /// The next frame, and the last ones that were played.
    next: u64,
    last: Vec<Frame>,
    /// How early packets are at least, since when.
    early: (Duration, Option<Instant>),
    /// How loud it is, and how much was made up because nothing came.
    pub level: f32,
    pub played: u64,
    pub concealed: u64,
}

impl Ear {
    pub fn new(cable: Arc<Cable>) -> Option<Ear> {
        let track = Track {
            id: 1,
            codec: Codec::Opus,
            setup: Default::default(),
            size: (RATE, 2),
            shown: (1, 1),
            colors: Colors::default(),
        };
        Some(Ear {
            cable,
            decoder: AudioDecoder::new(&track).ok()?,
            waiting: BTreeMap::new(),
            clock: None,
            delay: SHORTEST,
            next: 0,
            last: Vec::new(),
            early: (LONGEST, None),
            level: 0.0,
            played: 0,
            concealed: 0,
        })
    }

    fn time_of(&self, frame: u64) -> Option<Instant> {
        let (at, first) = self.clock?;
        if frame >= first { Some(at + frames(frame - first)) } else { at.checked_sub(frames(first - frame)) }
    }

    /// `frame`: the number of the first one in the packet.
    pub fn put(&mut self, frame: u64, data: Arc<[u8]>, now: Instant) {
        let time = self.time_of(frame);
        let is_far = time.is_none_or(|t| {
            t.saturating_duration_since(now) > Duration::from_secs(2)
                || now.saturating_duration_since(t) > Duration::from_secs(1)
        });
        if is_far {
            // The first one, or after a long pause.
            self.waiting.clear();
            (self.clock, self.next, self.early) = (Some((now + self.delay, frame)), frame, (LONGEST, Some(now)));
        } else if let (Some(t), Some(c)) = (time, &mut self.clock) {
            if frame < self.next {
                // Something else was played in its place already.
                let late = now.saturating_duration_since(t);
                if late > Duration::ZERO && self.delay < LONGEST {
                    self.delay += late.min(Duration::from_millis(40));
                    c.0 += late.min(Duration::from_millis(40));
                }
                return;
            }
            self.early.0 = self.early.0.min(t.saturating_duration_since(now));
            if self.early.1.is_none_or(|s| now.duration_since(s) > Duration::from_secs(8)) {
                // All of them could have waited less.
                if self.early.0 > SHORTEST && self.delay > SHORTEST {
                    let less = Duration::from_millis(5);
                    self.delay -= less;
                    c.0 -= less;
                }
                self.early = (LONGEST, Some(now));
            }
        }
        if self.waiting.len() < 200 {
            self.waiting.insert(frame, data);
        }
    }

    /// When the next one is played.
    pub fn due(&self) -> Option<Instant> {
        self.time_of(*self.waiting.first_key_value()?.0)
    }

    pub fn play(&mut self, now: Instant) {
        while self.due().is_some_and(|d| d <= now) {
            let Some((frame, data)) = self.waiting.pop_first() else { return };
            let gap = frame.saturating_sub(self.next);
            if (1..=u64::from(RATE) / 8).contains(&gap) {
                self.conceal(gap as usize);
            }
            let s = Sample { track: 1, dts: 0, pts: 0, duration: 0, key: true, data: data.to_vec().into() };
            let sound = self.decoder.decode(&s).map(|s| s.samples).unwrap_or_default();
            self.next = frame + sound.len() as u64;
            if sound.is_empty() {
                continue;
            }
            let sum: f32 = sound.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum();
            self.level = (sum / sound.len() as f32 / 2.0).sqrt().min(1.0);
            self.played += sound.len() as u64;
            self.cable.push(&sound);
            self.last = sound;
        }
    }

    /// Goes on with what was heard last, but quieter and quieter.
    fn conceal(&mut self, count: usize) {
        self.concealed += count as u64;
        let n = self.last.len();
        let made: Vec<Frame> = (0..count)
            .map(|i| {
                let k = 1.0 - i as f32 / 960.0;
                // Back and forth, so that nothing jumps.
                let at = if n == 0 {
                    None
                } else {
                    Some(n - 1 - if (i / n).is_multiple_of(2) { i % n } else { n - 1 - i % n })
                };
                at.filter(|_| k > 0.0).map_or([0.0; 2], |at| self.last[at].map(|v| v * k))
            })
            .collect();
        self.cable.push(&made);
    }
}

/// What goes to the other side.
pub struct Mouth {
    pub tap: Arc<Tap>,
    pub on: Arc<AtomicBool>,
    encoder: AudioEncoder,
    since: Instant,
    /// Frames that went to the encoder, and those in packets.
    given: u64,
    sent: u64,
    pub level: f32,
}

impl Mouth {
    /// `at`: the number of the first frame, which goes on from one source to
    /// the next.
    pub fn new(tap: Arc<Tap>, on: Arc<AtomicBool>, channels: usize, bits: f64, at: u64, now: Instant) -> Option<Mouth> {
        tap.take();
        let encoder = AudioEncoder::new(RATE, channels, bits).ok()?;
        Some(Mouth { tap, on, encoder, since: now, given: 0, sent: at, level: 0.0 })
    }

    /// Packets with the number of their first frame.
    pub fn speak(&mut self, now: Instant) -> Vec<(u64, Vec<u8>)> {
        let mut sound = self.tap.take();
        if !self.on.load(Ordering::Relaxed) {
            sound.fill([0.0; 2]);
        }
        // Where nothing comes there is silence, but time goes on.
        let all = (now.duration_since(self.since).as_micros() * u128::from(RATE) / 1_000_000) as u64;
        let missing = all.saturating_sub(self.given + sound.len() as u64);
        if missing > u64::from(RATE) / 12 {
            sound.resize(sound.len() + missing.min(u64::from(RATE)) as usize, [0.0; 2]);
            if missing > u64::from(RATE) {
                (self.since, self.given) = (now, 0);
            }
        } else if self.given > all + u64::from(RATE) / 4 {
            // A source whose clock is faster than ours.
            (self.since, self.given) = (now, 0);
        }
        self.given += sound.len() as u64;
        if !sound.is_empty() {
            let sum: f32 = sound.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum();
            self.level = (sum / sound.len() as f32 / 2.0).sqrt().min(1.0);
        }
        let packets = self.encoder.encode(0, &sound).unwrap_or_default();
        let mut out = Vec::with_capacity(packets.len());
        for p in packets {
            out.push((self.sent, p.data));
            self.sent += u64::from(RATE) / 50;
        }
        out
    }

    pub fn at(&self) -> u64 {
        self.sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(from: usize) -> Vec<Frame> {
        (from..from + 960).map(|i| [(i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5; 2]).collect()
    }

    /// Late, lost and mixed up packets still are one sound.
    #[test]
    fn a_bad_line() {
        let start = Instant::now();
        let source = Arc::new(Tap::default());
        let mut m =
            Mouth::new(source.clone(), Arc::new(AtomicBool::new(true)), 1, 64_000.0, 1 << 33, start).expect("a mouth");
        let mut packets = Vec::new();
        for i in 0..50 {
            source.push(tone(i * 960).into_iter());
            packets.extend(m.speak(start + Duration::from_millis(20 * i as u64 + 20)));
        }
        assert!((48..=51).contains(&packets.len()) && packets[1].0 - packets[0].0 == 960);
        let cable = Arc::new(Cable::live(RATE));
        let heard = Arc::new(Tap::default());
        cable.listen(&heard, RATE);
        let mut e = Ear::new(cable).expect("an ear");
        let mut arrivals: Vec<(u64, usize)> = (0..packets.len())
            .filter(|i| i % 17 != 5)
            .map(|i| (20 * i as u64 + [0, 25, 3, 0, 31, 8][i % 6], i))
            .collect();
        arrivals.sort_unstable();
        let mut all = Vec::new();
        for t in 0..1300u64 {
            let now = start + Duration::from_millis(t);
            for (_, i) in arrivals.iter().filter(|a| a.0 == t) {
                e.put(packets[*i].0, packets[*i].1.clone().into(), now);
            }
            e.play(now);
            all.extend(heard.take());
        }
        assert!(e.concealed >= 960 && e.concealed <= 4 * 960, "{}", e.concealed);
        assert!((44_000..52_000).contains(&all.len()), "{}", all.len());
        let middle = &all[9600..38_400];
        let loud = (middle.iter().map(|f| f[0] * f[0]).sum::<f32>() / middle.len() as f32).sqrt();
        assert!((0.28..0.38).contains(&loud), "{loud}");
        // Nonsense is only silence.
        e.put(u64::MAX, vec![0xFF; 9].into(), start);
        e.put(0, Vec::new().into(), start);
        e.play(start + Duration::from_secs(9));
    }

    #[test]
    fn silence_goes_on() {
        let start = Instant::now();
        let mut m =
            Mouth::new(Arc::default(), Arc::new(AtomicBool::new(true)), 2, 64_000.0, 0, start).expect("a mouth");
        let n: usize = (1..=100).map(|i| m.speak(start + Duration::from_millis(20 * i)).len()).sum();
        assert!((90..=100).contains(&n), "{n}");
    }
}
