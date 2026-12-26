//! What the nodes do that need more than a line.

use super::fft::Fft;
use super::{Block, QUANTUM};
use std::f32::consts::{FRAC_PI_2, PI};
use std::f64::consts::PI as PI64;
use std::sync::Arc;

pub fn decibels(v: f32) -> f32 {
    20.0 * v.log10()
}

pub fn linear(db: f32) -> f32 {
    10f32.powf(0.05 * db)
}

// ---- Waves ----

/// One turn of a wave, for low and for high tones: high ones leave out what
/// cannot be heard any more and would only disturb.
pub struct Wave {
    tables: Vec<Vec<f32>>,
    lowest: f32,
}

/// Steps between tables, of 1200 to an octave.
const CENTS: f32 = 400.0;

impl Wave {
    /// From the parts of the cosines and sines, which begin with the constant.
    pub fn new(cosines: &[f32], sines: &[f32], normal: bool, rate: f32) -> Wave {
        let size: usize = if rate <= 24_000.0 {
            2048
        } else if rate <= 88_200.0 {
            4096
        } else {
            16_384
        };
        let most = size / 2;
        let fft = Fft::new(size);
        let ranges = 3 * size.trailing_zeros() as usize;
        let mut scale = 1.0;
        let tables = (0..ranges).map(|r| {
            let parts = (2f32.powf(-(r as f32) * CENTS / 1200.0) * most as f32) as usize;
            let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
            for i in 1..cosines.len().min(sines.len()).min(most).min(parts + 1) {
                // Only the real part of the result counts.
                (re[i], im[i]) = (cosines[i], -sines[i]);
            }
            fft.run(&mut re, &mut im, true);
            if r == 0 && normal {
                let top = re.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                scale = if top > 0.0 { 1.0 / top } else { 1.0 };
            }
            re.iter_mut().for_each(|v| *v *= scale);
            re
        });
        Wave { tables: tables.collect(), lowest: rate / 2.0 / most as f32 }
    }

    pub fn basic(kind: &str, rate: f32) -> Wave {
        let sine = |n: usize| {
            let part = 2.0 / (n as f32 * PI);
            let odd = n % 2 == 1;
            match kind {
                "square" if odd => 2.0 * part,
                "sawtooth" => part * if odd { 1.0 } else { -1.0 },
                "triangle" if odd => 2.0 * part * part * if n / 2 % 2 == 1 { -1.0 } else { 1.0 },
                "sine" if n == 1 => 1.0,
                _ => 0.0,
            }
        };
        let sines: Vec<f32> = (0..8192).map(|n| if n == 0 { 0.0 } else { sine(n) }).collect();
        Wave::new(&vec![0.0; sines.len()], &sines, true, rate)
    }

    /// The value at `turn`, of 0 to 1, for a tone of this height.
    pub fn at(&self, turn: f64, tone: f32) -> f32 {
        let above = if tone != 0.0 { (tone.abs() / self.lowest).log2() } else { -1.0 };
        let range = (1.0 + above * 1200.0 / CENTS).clamp(0.0, (self.tables.len() - 1) as f32);
        let i = range as usize;
        let (full, less) = (&self.tables[i], &self.tables[(i + 1).min(self.tables.len() - 1)]);
        let size = full.len();
        let at = turn * size as f64;
        let k = at as usize % size;
        let part = (at - at.floor()) as f32;
        let read = |t: &[f32]| t[k] + (t[(k + 1) % size] - t[k]) * part;
        let (a, b) = (read(full), read(less));
        a + (b - a) * (range - i as f32)
    }
}

// ---- Filters ----

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Filter {
    Low,
    High,
    Band,
    LowShelf,
    HighShelf,
    Peak,
    Notch,
    All,
}

impl Filter {
    pub fn of(name: &str) -> Option<Filter> {
        Some(match name {
            "lowpass" => Filter::Low,
            "highpass" => Filter::High,
            "bandpass" => Filter::Band,
            "lowshelf" => Filter::LowShelf,
            "highshelf" => Filter::HighShelf,
            "peaking" => Filter::Peak,
            "notch" => Filter::Notch,
            "allpass" => Filter::All,
            _ => return None,
        })
    }

    /// `b0 b1 b2 a1 a2` for a frequency as part of half the rate.
    pub fn numbers(self, tone: f64, q: f64, gain: f64) -> [f64; 5] {
        let tone = tone.clamp(0.0, 1.0);
        let one = |v: f64| [v, 0.0, 0.0, 0.0, 0.0];
        let a = 10f64.powf(gain / 40.0);
        let (sin, cos) = (PI64 * tone).sin_cos();
        let whole = |b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64| [b0, b1, b2, a1, a2].map(|v| v / a0);
        let at_end = tone == 0.0 || tone == 1.0;
        match self {
            Filter::Low if tone == 1.0 => one(1.0),
            Filter::Low if tone == 0.0 => one(0.0),
            Filter::High if tone == 1.0 => one(0.0),
            Filter::High if tone == 0.0 => one(1.0),
            Filter::Low | Filter::High => {
                let alpha = 0.5 * sin * 10f64.powf(-0.05 * q);
                let b = if self == Filter::Low { 1.0 - cos } else { 1.0 + cos };
                let middle = if self == Filter::Low { b } else { -b };
                whole(b / 2.0, middle, b / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
            }
            Filter::Band if at_end => one(0.0),
            Filter::Band if q <= 0.0 => one(1.0),
            Filter::Peak if at_end => one(1.0),
            Filter::Peak if q <= 0.0 => one(a * a),
            Filter::Notch if at_end => one(1.0),
            Filter::Notch if q <= 0.0 => one(0.0),
            Filter::All if at_end => one(1.0),
            Filter::All if q <= 0.0 => one(-1.0),
            Filter::Band | Filter::Peak | Filter::Notch | Filter::All => {
                let alpha = sin / (2.0 * q);
                let k = 2.0 * cos;
                match self {
                    Filter::Band => whole(alpha, 0.0, -alpha, 1.0 + alpha, -k, 1.0 - alpha),
                    Filter::Notch => whole(1.0, -k, 1.0, 1.0 + alpha, -k, 1.0 - alpha),
                    Filter::All => whole(1.0 - alpha, -k, 1.0 + alpha, 1.0 + alpha, -k, 1.0 - alpha),
                    _ => whole(1.0 + alpha * a, -k, 1.0 - alpha * a, 1.0 + alpha / a, -k, 1.0 - alpha / a),
                }
            }
            Filter::LowShelf if tone == 1.0 => one(a * a),
            Filter::LowShelf if tone == 0.0 => one(1.0),
            Filter::HighShelf if tone == 1.0 => one(1.0),
            Filter::HighShelf if tone == 0.0 => one(a * a),
            Filter::LowShelf | Filter::HighShelf => {
                let alpha = 0.5 * sin * 2f64.sqrt();
                let k = 2.0 * alpha * a.sqrt();
                let s = if self == Filter::LowShelf { 1.0 } else { -1.0 };
                let (more, less) = (a + 1.0, a - 1.0);
                whole(
                    a * (more - s * less * cos + k),
                    s * 2.0 * a * (less - s * more * cos),
                    a * (more - s * less * cos - k),
                    more + s * less * cos + k,
                    -s * 2.0 * (less + s * more * cos),
                    more + s * less * cos - k,
                )
            }
        }
    }
}

/// How loud a tone gets by a filter, and by how much it is turned.
pub fn response(b: &[f64], a: &[f64], tone: f64) -> (f32, f32) {
    let sum = |v: &[f64]| {
        v.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, v)| {
            let (s, c) = (-PI64 * tone * i as f64).sin_cos();
            (re + v * c, im + v * s)
        })
    };
    let ((br, bi), (ar, ai)) = (sum(b), sum(a));
    let size = ar * ar + ai * ai;
    let (re, im) = ((br * ar + bi * ai) / size, (bi * ar - br * ai) / size);
    (re.hypot(im) as f32, im.atan2(re) as f32)
}

// ---- Loud things less loud ----

/// The compressor of WebKit and Chromium, step by step: pages are tuned to it.
pub struct Compressor {
    rate: f32,
    average: f32,
    gain: f32,
    pub reduction: f32,
    /// The largest difference since it began to get less loud.
    most: Option<f32>,
    delay: Vec<[f32; 2]>,
    read: usize,
    write: usize,
    known: [f32; 3],
    curve: Curve,
}

#[derive(Default, Clone, Copy)]
struct Curve {
    threshold: f32,
    knee: f32,
    knee_db: f32,
    result_db: f32,
    slope: f32,
    k: f32,
}

impl Curve {
    fn new([threshold, knee, ratio]: [f32; 3]) -> Curve {
        let mut c = Curve { threshold: linear(threshold), slope: 1.0 / ratio, ..Curve::default() };
        let x = linear(threshold + knee);
        let (mut low, mut high, mut k) = (0.1f32, 10_000f32, 5f32);
        for _ in 0..15 {
            if c.slope_at(x, k) < c.slope {
                high = k
            } else {
                low = k
            }
            k = (low * high).sqrt();
        }
        (c.k, c.knee_db, c.knee) = (k, threshold + knee, x);
        c.result_db = decibels(c.bent(x, k));
        c
    }

    fn bent(&self, x: f32, k: f32) -> f32 {
        if x < self.threshold { x } else { self.threshold + (1.0 - (-k * (x - self.threshold)).exp()) / k }
    }

    fn slope_at(&self, x: f32, k: f32) -> f32 {
        if x < self.threshold {
            return 1.0;
        }
        let x2 = x * 1.001;
        (decibels(self.bent(x2, k)) - decibels(self.bent(x, k))) / (decibels(x2) - decibels(x))
    }

    fn of(&self, x: f32) -> f32 {
        if x < self.knee {
            self.bent(x, self.k)
        } else {
            linear(self.result_db + self.slope * (decibels(x) - self.knee_db))
        }
    }
}

const ROOM: usize = 1024;

impl Compressor {
    pub fn new(rate: f32) -> Compressor {
        Compressor {
            rate,
            average: 0.0,
            gain: 1.0,
            reduction: 0.0,
            most: None,
            delay: vec![[0.0; 2]; ROOM],
            read: 0,
            write: ((0.006 * rate) as usize).min(ROOM - 1),
            known: [f32::NAN; 3],
            curve: Curve::default(),
        }
    }

    pub fn run(&mut self, sound: &mut [Block; 2], curve: [f32; 3], attack: f32, release: f32) {
        if self.known != curve {
            (self.known, self.curve) = (curve, Curve::new(curve));
        }
        let c = self.curve;
        let louder = (1.0 / c.of(1.0)).powf(0.6);
        let attack = attack.max(0.001) * self.rate;
        let release = release * self.rate;
        let steady = 0.0025 * self.rate;
        let [y1, y2, y3, y4] = [0.09, 0.16, 0.42, 0.98].map(|z| release * z);
        #[allow(clippy::excessive_precision)]
        let way = [
            0.999_999_999_999_999_8 * y1 + 1.843_221_968_432_392_3e-16 * y2 - 1.937_339_435_167_642_3e-16 * y3
                + 8.824_516_011_816_245e-18 * y4,
            -1.578_832_035_284_588_8 * y1 + 2.330_583_703_207_428_6 * y2 - 0.914_119_420_484_042_9 * y3
                + 0.162_367_752_561_203_2 * y4,
            0.533_414_286_910_642_4 * y1 - 1.272_736_789_213_631 * y2 + 0.925_885_604_220_751_2 * y3
                - 0.186_563_101_917_762_26 * y4,
            0.087_834_631_382_072_34 * y1 - 0.169_416_296_792_562_2 * y2 + 0.085_880_579_515_952_72 * y3
                - 0.004_298_914_105_462_83 * y4,
            -0.042_416_883_008_123_074 * y1 + 0.111_569_382_798_760_2 * y2 - 0.097_646_763_252_658_72 * y3
                + 0.028_494_263_462_021_576 * y4,
        ];
        let fall = 1.0 - (-1.0 / (0.325 * self.rate)).exp();
        for start in (0..QUANTUM).step_by(32) {
            let sane = |v: f32, or: f32| if v.is_finite() { v } else { or };
            self.average = sane(self.average, 1.0);
            let wanted = self.average.asin() / FRAC_PI_2;
            let apart = decibels(self.gain / wanted);
            let speed = if wanted > self.gain {
                self.most = None;
                let x = 0.25 * (sane(apart, -1.0).clamp(-12.0, 0.0) + 12.0);
                let frames = way.iter().rev().fold(0.0, |v, w| v * x + w);
                linear(5.0 / frames)
            } else {
                let apart = sane(apart, 1.0);
                let most = self.most.map_or(apart, |m| m.max(apart));
                self.most = Some(most);
                1.0 - (0.25 / most.max(0.5)).powf(1.0 / attack)
            };
            #[allow(clippy::needless_range_loop)] // Two channels in step.
            for i in start..start + 32 {
                let now = [sound[0][i], sound[1][i]];
                self.delay[self.write] = now;
                let loud = now[0].abs().max(now[1].abs());
                let less = if loud <= 0.0001 { 1.0 } else { c.of(loud) / loud };
                let db = (-decibels(less)).max(2.0);
                let rate = if less > self.average { linear(db / steady) - 1.0 } else { 1.0 };
                self.average = sane((self.average + (less - self.average) * rate).min(1.0), 1.0);
                if speed < 1.0 {
                    self.gain += (wanted - self.gain) * speed;
                } else {
                    self.gain = (self.gain * speed).min(1.0);
                }
                let soft = (FRAC_PI_2 * self.gain).sin();
                let db = decibels(soft);
                if db < self.reduction {
                    self.reduction = db;
                } else {
                    self.reduction += (db - self.reduction) * fall;
                }
                let old = self.delay[self.read];
                (sound[0][i], sound[1][i]) = (old[0] * soft * louder, old[1] * soft * louder);
                (self.read, self.write) = ((self.read + 1) % ROOM, (self.write + 1) % ROOM);
            }
        }
    }
}

// ---- Rooms ----

/// The echo of a room, block by block.
pub struct Echo {
    fft: Fft,
    /// For each channel of the room its sound in pieces, as waves.
    parts: Vec<Vec<Waves>>,
    /// The last blocks of each channel that came in, as waves.
    heard: Vec<Vec<Waves>>,
    last: Vec<Block>,
    at: usize,
}

type Waves = ([f32; QUANTUM * 2], [f32; QUANTUM * 2]);

impl Echo {
    pub fn new(room: &[Vec<f32>], normal: bool, rate: f32) -> Echo {
        let fft = Fft::new(QUANTUM * 2);
        let length = room.first().map_or(0, Vec::len);
        let mut scale = 1.0;
        if normal {
            let power: f32 = room.iter().flatten().map(|v| v * v).sum();
            let power = (power / (room.len() * length).max(1) as f32).sqrt();
            let power = if power.is_finite() { power.max(0.000_125) } else { 0.000_125 };
            scale = 0.001_25 / power * 44_100.0 / rate;
            if room.len() == 4 {
                scale *= 0.5;
            }
        }
        // The way back makes everything larger.
        let scale = scale / (QUANTUM * 2) as f32;
        let piece = |c: &[f32]| {
            let mut w: Waves = ([0.0; QUANTUM * 2], [0.0; QUANTUM * 2]);
            w.0.iter_mut().zip(c).for_each(|(w, v)| *w = v * scale);
            fft.run(&mut w.0, &mut w.1, false);
            w
        };
        let parts: Vec<Vec<Waves>> = room.iter().map(|c| c.chunks(QUANTUM).map(piece).collect()).collect();
        Echo { fft, parts, heard: Vec::new(), last: Vec::new(), at: 0 }
    }

    pub fn channels(&self) -> usize {
        self.parts.len()
    }

    /// How long something can still be heard after it has ended.
    pub fn blocks(&self) -> usize {
        self.parts.first().map_or(0, Vec::len)
    }

    fn part(&self, heard: usize, room: usize) -> Block {
        let (mut re, mut im) = ([0.0; QUANTUM * 2], [0.0; QUANTUM * 2]);
        let n = self.blocks();
        for (i, (pr, pi)) in self.parts[room].iter().enumerate() {
            let (hr, hi) = &self.heard[heard][(self.at + n - i) % n];
            for k in 0..QUANTUM * 2 {
                re[k] += pr[k] * hr[k] - pi[k] * hi[k];
                im[k] += pr[k] * hi[k] + pi[k] * hr[k];
            }
        }
        self.fft.run(&mut re, &mut im, true);
        std::array::from_fn(|i| re[QUANTUM + i])
    }

    /// `sound` has one or two channels, and so has what comes back.
    pub fn run(&mut self, sound: &[Block]) -> Vec<Block> {
        let n = self.blocks();
        if n == 0 {
            return vec![[0.0; QUANTUM]];
        }
        while self.heard.len() < sound.len() {
            // One channel becomes two that were the same until now.
            let (h, l) = (self.heard.first().cloned(), self.last.first().copied());
            self.heard.push(h.unwrap_or_else(|| vec![([0.0; QUANTUM * 2], [0.0; QUANTUM * 2]); n]));
            self.last.push(l.unwrap_or([0.0; QUANTUM]));
        }
        self.at = (self.at + 1) % n;
        for i in 0..self.heard.len() {
            let now = sound.get(i).unwrap_or(&sound[0]);
            let mut w: Waves = ([0.0; QUANTUM * 2], [0.0; QUANTUM * 2]);
            w.0[..QUANTUM].copy_from_slice(&self.last[i]);
            w.0[QUANTUM..].copy_from_slice(now);
            self.last[i] = *now;
            self.fft.run(&mut w.0, &mut w.1, false);
            self.heard[i][self.at] = w;
        }
        let right = self.heard.len() - 1;
        match self.parts.len() {
            1 if right == 0 => vec![self.part(0, 0)],
            1 => vec![self.part(0, 0), self.part(1, 0)],
            2 => vec![self.part(0, 0), self.part(right, 1)],
            _ => {
                let add = |a: Block, b: Block| std::array::from_fn(|i| a[i] + b[i]);
                vec![add(self.part(0, 0), self.part(right, 2)), add(self.part(0, 1), self.part(right, 3))]
            }
        }
    }
}

// ---- Looking at sound ----

pub struct Analyser {
    ring: Vec<f32>,
    at: usize,
    pub size: usize,
    pub range: (f32, f32),
    pub smooth: f32,
    levels: Vec<f32>,
    /// The block for which the levels are.
    done: Option<u64>,
}

const LONGEST: usize = 32_768;

impl Default for Analyser {
    fn default() -> Analyser {
        let ring = vec![0.0; LONGEST];
        Analyser { ring, at: 0, size: 2048, range: (-100.0, -30.0), smooth: 0.8, levels: Vec::new(), done: None }
    }
}

impl Analyser {
    pub fn hear(&mut self, b: &Block) {
        self.ring[self.at..self.at + QUANTUM].copy_from_slice(b);
        self.at = (self.at + QUANTUM) % LONGEST;
    }

    pub fn shape(&self) -> Vec<f32> {
        (0..self.size).map(|i| self.ring[(self.at + LONGEST - self.size + i) % LONGEST]).collect()
    }

    /// How loud each tone is, in decibels.
    pub fn tones(&mut self, frame: u64) -> Vec<f32> {
        if self.levels.len() != self.size / 2 {
            (self.levels, self.done) = (vec![0.0; self.size / 2], None);
        }
        if self.done.replace(frame) != Some(frame) {
            let mut re = self.shape();
            for (i, v) in re.iter_mut().enumerate() {
                let x = 2.0 * PI64 * i as f64 / self.size as f64;
                *v *= (0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos()) as f32;
            }
            let mut im = vec![0.0; self.size];
            Fft::new(self.size).run(&mut re, &mut im, false);
            let k = self.smooth;
            for (i, l) in self.levels.iter_mut().enumerate() {
                let now = re[i].hypot(im[i]) / self.size as f32;
                let v = k * *l + (1.0 - k) * now;
                *l = if v.is_finite() { v } else { 0.0 };
            }
        }
        self.levels.iter().map(|v| decibels(*v)).collect()
    }
}

/// Sound that is there as a whole.
pub struct Clip {
    pub rate: f32,
    pub channels: Vec<Vec<f32>>,
}

pub type Room = Arc<Clip>;
