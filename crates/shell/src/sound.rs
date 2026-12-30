//! Sound on its way to the loudspeaker. A site writes into a ring of shared
//! memory; the browser alone talks to the device and takes from the ring.
//! Nothing in the ring can do harm: positions are limited and samples are
//! only numbers.

use crate::capture::number;
use crate::echo;
use crate::os;
use crate::proto::ToSite;
use crate::sites::Site;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use fastshark_engine::media::sound::{Device, Frame};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Frames in the ring: more than half a second at usual rates.
const FRAMES: usize = 32 << 10;
/// Numbers before the frames.
const HEAD: usize = 8;
const BYTES: usize = (HEAD + FRAMES) * 8;

/// Frames that the device has taken.
const TAKEN: usize = 0;
/// The frame that was heard at `STAMP`, in nanoseconds since 1970.
const HEARD: usize = 1;
const STAMP: usize = 2;
/// The device is not there any more.
const GONE: usize = 3;
/// How many frames it takes at once.
const CHUNK: usize = 4;
/// Written by the site: the end of what may be heard.
const WRITTEN: usize = 5;

fn nanos() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
}

fn pack(f: Frame) -> u64 {
    u64::from(f[0].to_bits()) << 32 | u64::from(f[1].to_bits())
}

/// Any bits may be there; what is not a sound is silence.
fn unpack(v: u64) -> Frame {
    [(v >> 32) as u32, v as u32]
        .map(|b| Some(f32::from_bits(b)).filter(|v| v.is_finite()).map_or(0.0, |v| v.clamp(-1.0, 1.0)))
}

/// The site's end.
pub struct Ring {
    memory: os::Memory,
    rate: u32,
    /// Time never goes back.
    last: AtomicU64,
}

impl Ring {
    pub fn open(rate: u32, handle: u64) -> Option<Ring> {
        Some(Ring { memory: os::Memory::open(handle, BYTES)?, rate, last: AtomicU64::new(0) })
    }
}

impl Device for Ring {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn heard(&self) -> u64 {
        let n = self.memory.numbers();
        let get = |i: usize| n[i].load(Ordering::Acquire);
        let passed = nanos().saturating_sub(get(STAMP)).min(200_000_000);
        let now = get(HEARD) + passed * u64::from(self.rate) / 1_000_000_000;
        let now = now.min(get(TAKEN));
        self.last.fetch_max(now, Ordering::Relaxed).max(now)
    }

    fn taken(&self) -> u64 {
        self.memory.numbers()[TAKEN].load(Ordering::Acquire)
    }

    fn chunk(&self) -> u64 {
        self.memory.numbers()[CHUNK].load(Ordering::Relaxed)
    }

    fn write(&self, at: u64, frames: &[Frame]) {
        let n = self.memory.numbers();
        for (i, f) in frames.iter().enumerate().take(FRAMES) {
            n[HEAD + (at as usize + i) % FRAMES].store(pack(*f), Ordering::Relaxed);
        }
        n[WRITTEN].store(at + frames.len() as u64, Ordering::Release);
    }

    fn is_gone(&self) -> bool {
        self.memory.numbers()[GONE].load(Ordering::Relaxed) != 0
    }
}

/// Fills a buffer of the device. `latency` is the time until it is heard.
/// The count of frames is kept here, because the site could change the one in
/// the ring.
fn take(ring: &os::Memory, count: &mut u64, out: &mut [f32], channels: usize, rate: u32, latency: Duration) {
    let n = ring.numbers();
    let taken = *count;
    let written = n[WRITTEN].load(Ordering::Acquire);
    let chunk = (out.len() / channels) as u64;
    *count += chunk;
    for (i, all) in (taken..).zip(out.chunks_exact_mut(channels)) {
        all.fill(0.0);
        // What was not written in time is old.
        if i >= written || written - i > FRAMES as u64 {
            continue;
        }
        let [l, r] = unpack(n[HEAD + (i % FRAMES as u64) as usize].load(Ordering::Relaxed));
        match all {
            [one] => *one = (l + r) / 2.0,
            [a, b, ..] => (*a, *b) = (l, r),
            [] => {}
        }
    }
    let late = (latency.as_secs_f64().min(1.0) * f64::from(rate)) as u64;
    n[HEARD].store(taken.saturating_sub(late), Ordering::Release);
    n[STAMP].store(nanos(), Ordering::Release);
    n[CHUNK].store(chunk, Ordering::Relaxed);
    n[TAKEN].store(*count, Ordering::Release);
}

/// So many loudspeakers at the same time for one site.
const MOST: usize = 4;

/// The browser's end for one site. Dropping it closes the devices.
pub struct Output(SyncSender<(String, bool)>);

impl Output {
    pub fn new(site: Weak<Site>) -> Output {
        let (tx, rx) = sync_channel(16);
        let t = std::thread::Builder::new().name("sound".into()).stack_size(1 << 20);
        let _ = t.spawn(move || serve(&site, &rx));
        Output(tx)
    }

    /// Opens or closes a device. The site gets an answer when it opens.
    pub fn want(&self, device: String, on: bool) {
        // More than a few are not asked by honest sites.
        let _ = self.0.try_send((device, on));
    }
}

fn serve(site: &Weak<Site>, wanted: &Receiver<(String, bool)>) {
    let mut streams: HashMap<String, (cpal::Stream, Arc<os::Memory>)> = HashMap::new();
    loop {
        let (device, on) = match wanted.recv_timeout(Duration::from_secs(1)) {
            Ok(w) => w,
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                streams.retain(|_, (_, m)| m.numbers()[GONE].load(Ordering::Relaxed) == 0);
                continue;
            }
        };
        streams.remove(&device);
        if !on {
            continue;
        }
        let new = if streams.len() < MOST { open(&device) } else { None };
        let Some(site) = site.upgrade() else { return };
        let given = new.is_some_and(|(s, m, rate)| {
            let ok = site.hand_over(&m, |handle| ToSite::Sound { device: device.clone(), rate, handle });
            if ok {
                streams.insert(device.clone(), (s, m));
            }
            ok
        });
        if !given {
            site.send(ToSite::Sound { device, rate: 0, handle: 0 });
        }
    }
}

/// The usual one has no name; the others are called as in `capture::devices`.
fn open(name: &str) -> Option<(cpal::Stream, Arc<os::Memory>, u32)> {
    let host = cpal::default_host();
    let is_it = |d: &cpal::Device| d.description().is_ok_and(|d| number(d.name()) == name);
    let device = if name.is_empty() { host.default_output_device() } else { host.output_devices().ok()?.find(is_it) }?;
    let config = device.default_output_config().ok()?;
    let (format, config) = (config.sample_format(), config.config());
    let (rate, channels) = (config.sample_rate, usize::from(config.channels));
    if channels == 0 || !(8_000..=192_000).contains(&rate) {
        return None;
    }
    let memory = Arc::new(os::Memory::both(BYTES)?);
    let stream = match format {
        cpal::SampleFormat::I16 => start::<i16>(&device, config, &memory),
        cpal::SampleFormat::I32 => start::<i32>(&device, config, &memory),
        cpal::SampleFormat::U8 => start::<u8>(&device, config, &memory),
        _ => start::<f32>(&device, config, &memory),
    }?;
    stream.play().ok()?;
    Some((stream, memory, rate))
}

fn start<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    memory: &Arc<os::Memory>,
) -> Option<cpal::Stream> {
    let (rate, channels) = (config.sample_rate, usize::from(config.channels));
    let (ring, lost) = (memory.clone(), memory.clone());
    let (mut buffer, mut count) = (Vec::new(), 0);
    let source = echo::new_source();
    let fill = move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
        let t = info.timestamp();
        buffer.resize(out.len(), 0.0);
        take(&ring, &mut count, &mut buffer, channels, rate, t.playback.duration_since(t.callback));
        echo::played(source, rate, &buffer, channels);
        for (o, v) in out.iter_mut().zip(&buffer) {
            *o = T::from_sample_(*v);
        }
    };
    let failed = move |e: cpal::Error| {
        use cpal::ErrorKind::{DeviceNotAvailable, HostUnavailable, StreamInvalidated};
        if matches!(e.kind(), DeviceNotAvailable | HostUnavailable | StreamInvalidated) {
            lost.numbers()[GONE].store(1, Ordering::Relaxed);
        }
    };
    device.build_output_stream(config, fill, failed, Some(Duration::from_secs(2))).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_between_two() {
        let memory = os::Memory::both(BYTES).expect("memory");
        let (mut out, mut count) = ([9.0; 20], 0);
        take(&memory, &mut count, &mut out, 2, 1000, Duration::ZERO);
        assert_eq!((out, memory.numbers()[TAKEN].load(Ordering::Relaxed)), ([0.0; 20], 10));
        let ring = Ring { memory, rate: 1000, last: AtomicU64::new(0) };
        ring.write(10, &[[0.5, -0.5], [f32::NAN, 7.0]]);
        take(&ring.memory, &mut count, &mut out, 2, 1000, Duration::from_millis(5));
        assert_eq!(out[..6], [0.5, -0.5, 0.0, 1.0, 0.0, 0.0]);
        assert_eq!((ring.taken(), ring.chunk()), (20, 10));
        assert!((5..=20).contains(&ring.heard()));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(ring.heard(), 20);
        // Whatever a site writes there, only sounds come out.
        for (i, v) in ring.memory.numbers().iter().enumerate() {
            v.store(u64::MAX - i as u64, Ordering::Relaxed);
        }
        for channels in 1..4 {
            take(&ring.memory, &mut count, &mut out, channels, 192_000, Duration::MAX);
            assert!(out.iter().all(|v| (-1.0..=1.0).contains(v) || *v == 9.0));
        }
        for v in ring.memory.numbers() {
            v.store(u64::MAX, Ordering::Relaxed);
        }
        let _ = (ring.heard(), ring.taken());
    }
}
