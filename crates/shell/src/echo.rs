//! Makes the sound of a microphone good for a call: without what our own
//! speakers play, without noise, and always about as loud.

use fastshark_engine::capture::Ear;
use fastshark_engine::media::sound::{Frame, Resampler};
use sonora::config::{EchoCanceller, GainController2, HighPassFilter, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

const RATE: u32 = 48_000;
/// Ten milliseconds, as much as is looked at in one go.
const PIECE: usize = RATE as usize / 100;
/// Longest time that is kept: whoever listens has not come to it.
const LATE: usize = RATE as usize / 2;

/// What the speakers play, by the site that it comes from.
#[derive(Default)]
struct Played(Mutex<HashMap<u64, (Resampler, VecDeque<f32>)>>);

static LISTENERS: Mutex<Vec<Weak<Played>>> = Mutex::new(Vec::new());

pub fn new_source() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Something goes to the speakers. They must not wait for anybody.
pub fn played(source: u64, rate: u32, sound: &[f32], channels: usize) {
    let Ok(mut all) = LISTENERS.try_lock() else { return };
    if all.is_empty() || channels == 0 {
        return;
    }
    all.retain(|l| l.strong_count() > 0);
    let one = |f: &[f32]| [(f[0] + f.get(1).copied().unwrap_or(f[0])) / 2.0; 2];
    let frames: Vec<Frame> = sound.chunks_exact(channels).map(one).collect();
    for l in all.iter().filter_map(Weak::upgrade) {
        let Ok(mut map) = l.0.try_lock() else { continue };
        let (other, queue) = map.entry(source).or_insert_with(|| (Resampler::new(rate, RATE), VecDeque::new()));
        let mut out = Vec::new();
        other.push(&frames, &mut out);
        queue.extend(out.iter().map(|f| f[0]));
        let more = queue.len().saturating_sub(LATE);
        queue.drain(..more);
    }
}

pub struct Cleaner {
    inner: AudioProcessing,
    played: Arc<Played>,
    /// Pieces since something was played.
    quiet: u32,
}

impl Cleaner {
    /// Nothing if the page wants the sound as it is.
    pub fn new(ear: &Ear) -> Option<Cleaner> {
        if !(ear.no_echo || ear.no_noise || ear.even) {
            return None;
        }
        let config = Config {
            echo_canceller: ear.no_echo.then(EchoCanceller::default),
            noise_suppression: ear.no_noise.then(NoiseSuppression::default),
            gain_controller2: ear
                .even
                .then(|| GainController2 { adaptive_digital: Some(Default::default()), ..GainController2::default() }),
            high_pass_filter: Some(HighPassFilter::default()),
            ..Config::default()
        };
        let one = StreamConfig::new(RATE, 1);
        let inner = AudioProcessing::builder().config(config).capture_config(one).render_config(one).build();
        let played = Arc::new(Played::default());
        if ear.no_echo {
            LISTENERS.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&played));
        }
        Some(Cleaner { inner, played, quiet: 0 })
    }

    /// The next piece of what was played, all of it together.
    fn next_played(&self) -> Option<Vec<f32>> {
        let mut map = self.played.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out: Option<Vec<f32>> = None;
        for (_, queue) in map.values_mut().filter(|q| q.1.len() >= PIECE) {
            let sum = out.get_or_insert_with(|| vec![0.0; PIECE]);
            sum.iter_mut().zip(queue.drain(..PIECE)).for_each(|(s, v)| *s = (*s + v).clamp(-1.0, 1.0));
        }
        out
    }

    /// Takes whole pieces out of `sound`.
    pub fn clean(&mut self, sound: &mut Vec<Frame>) -> Vec<Frame> {
        let whole = sound.len() / PIECE * PIECE;
        let mut out = Vec::with_capacity(whole);
        let mut room = vec![0.0; PIECE];
        for piece in sound[..whole].chunks_exact(PIECE) {
            let mut any = false;
            while let Some(p) = self.next_played() {
                any = true;
                let _ = self.inner.process_render_f32(&[&p], &mut [&mut room]);
            }
            self.quiet = if any { 0 } else { self.quiet + 1 };
            // A pause of the speakers is something else than one that comes late.
            if self.quiet > 10 {
                let _ = self.inner.process_render_f32(&[&vec![0.0; PIECE]], &mut [&mut room]);
            }
            let one: Vec<f32> = piece.iter().map(|f| (f[0] + f[1]) / 2.0).collect();
            let ok = self.inner.process_capture_f32(&[&one], &mut [&mut room]).is_ok();
            let from = if ok { &room } else { &one };
            out.extend(from.iter().map(|v| [if v.is_finite() { *v } else { 0.0 }; 2]));
        }
        sound.drain(..whole);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The speakers play something that comes back into the microphone.
    #[test]
    fn no_echo() {
        let ear = Ear { no_echo: true, ..Ear::default() };
        let mut c = Cleaner::new(&ear).expect("something to do");
        let source = new_source();
        // Not the same twice, as with a voice.
        let mut state = 7u32;
        let mut low = 0.0;
        let mut far = Vec::new();
        for i in 0..RATE as usize * 8 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low += ((state >> 16) as f32 / 32768.0 - 1.0 - low) * 0.2;
            let loud = (i as f32 / 9000.0).sin().max(0.0);
            far.push(low * loud);
        }
        let late = 1500;
        let mut heard: Vec<f32> = Vec::new();
        for (k, piece) in far.chunks_exact(PIECE).enumerate() {
            played(source, RATE, piece, 1);
            let at = k * PIECE;
            let back = |i: usize| if i < late { 0.0 } else { far[i - late] * 0.4 };
            let mut mic: Vec<Frame> = (at..at + PIECE).map(|i| [back(i); 2]).collect();
            heard.extend(c.clean(&mut mic).iter().map(|f| f[0]));
        }
        let power = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32;
        let half = far.len() / 2;
        let (echo, left) = (power(&far[half..]) * 0.16, power(&heard[half..]));
        assert!(left < echo / 50.0, "{echo} {left}");
        assert!(Cleaner::new(&Ear::default()).is_none());
    }
}
