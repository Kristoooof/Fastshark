//! Opens microphones, cameras and the screen for sites, once the user has
//! allowed it.

use crate::echo::Cleaner;
use crate::os;
use crate::proto::{Held, ToSite};
use crate::sites::Site;
use crate::wire::Blob;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use fastshark_engine::capture::{Device, Ear, Eye, Kind, Listen, Wanted, Why};
use fastshark_engine::media::encode::Planes;
use fastshark_engine::media::sound::{Frame, Resampler};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
/// Bytes that may wait for a site. What comes too late is of no use.
pub const MAX_LATE: usize = 8 << 20;

/// Instead of real devices there are a tone and a picture that moves, and
/// nobody is asked. Only for tests.
static PRETENDS: AtomicBool = AtomicBool::new(false);

pub fn pretend() {
    PRETENDS.store(true, Ordering::Relaxed);
}

pub fn pretends() -> bool {
    PRETENDS.load(Ordering::Relaxed)
}

/// Somewhere pictures come from.
pub trait Camera {
    fn name(&self) -> String;
    /// Waits for the next one. Nothing if there will be no more.
    fn next(&mut self) -> Option<Planes>;
}

/// What a site uses. Dropping it closes all.
#[derive(Default)]
pub struct Running {
    /// Whatever ends the sound when it is dropped.
    sound: Option<Box<dyn Send>>,
    picture: Option<Arc<AtomicBool>>,
    /// A question about a passkey, which ends with this.
    pub key: Option<crate::keys::Question>,
}

impl Running {
    /// Pictures that somebody else sends as long as this is on, and sound as
    /// long as that is there.
    pub fn of_tab(on: Arc<AtomicBool>, sound: Option<Box<dyn Send>>) -> Running {
        let mut r = Running::default();
        (r.picture, r.sound) = (Some(on), sound);
        r
    }

    /// Returns whether nothing is open any more.
    pub fn stop(&mut self, picture: bool) -> bool {
        if !picture {
            self.sound = None;
        } else if let Some(on) = self.picture.take() {
            on.store(false, Ordering::Relaxed);
        }
        self.sound.is_none() && self.picture.is_none()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop(true);
    }
}

/// Everything that can be opened.
pub fn devices() -> Vec<Device> {
    if pretends() {
        let one = |kind, name: &str| Device { kind, id: name.into(), name: name.into() };
        return vec![one(Kind::Microphone, "Próbamikrofon"), one(Kind::Camera, "Próbakamera")];
    }
    let host = cpal::default_host();
    let mut out = Vec::new();
    let name = |d: &cpal::Device| d.description().map(|d| d.name().to_string()).ok();
    let inputs = host.input_devices().into_iter().flatten().map(|d| (Kind::Microphone, d));
    let outputs = host.output_devices().into_iter().flatten().map(|d| (Kind::Speaker, d));
    for (kind, d) in inputs.chain(outputs) {
        if let Some(name) = name(&d) {
            out.push(Device { kind, id: number(&name), name });
        }
    }
    let at = out.iter().filter(|d| d.kind == Kind::Microphone).count();
    let cameras = os::cameras().into_iter().map(|(id, name)| Device { kind: Kind::Camera, id: number(&id), name });
    out.splice(at..at, cameras);
    out
}

/// Windows that can be shown, by what the system calls them, with their titles.
pub fn windows() -> Vec<(String, String)> {
    if pretends() {
        return vec![("1".into(), "Próbaablak".into()), ("2".into(), "Másik próbaablak".into())];
    }
    os::windows()
}

/// Pages do not have to know what the system calls it.
pub fn number(name: &str) -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    static KEY: OnceLock<RandomState> = OnceLock::new();
    let mut h = KEY.get_or_init(RandomState::new).build_hasher();
    h.write(name.as_bytes());
    format!("{:016x}", h.finish())
}

/// Opens what the site wants. It hears of it when that is done.
pub fn open(site: &Weak<Site>, id: u64, wish: Wanted) -> Running {
    let mut running = Running::default();
    let (told, answers) = channel::<Result<(bool, String), Why>>();
    let count = usize::from(wish.sound.is_some()) + usize::from(wish.picture.is_some());
    if let Some(ear) = wish.sound {
        let (stop, stopped) = channel();
        running.sound = Some(Box::new(stop));
        let (site, told) = (site.clone(), told.clone());
        spawn("microphone", move || listen(&site, id, &ear, &told, &stopped));
    }
    if let Some(eye) = wish.picture {
        let on = Arc::new(AtomicBool::new(true));
        running.picture = Some(on.clone());
        let site = site.clone();
        spawn("camera", move || look(&site, id, &eye, &told, &on));
    }
    if let Some(exact) = wish.place {
        let on = Arc::new(AtomicBool::new(true));
        running.picture = Some(on.clone());
        let site = site.clone();
        spawn("place", move || locate(&site, id, exact, &on));
        return running;
    }
    if let Some(wish) = wish.listen {
        let on = Arc::new(AtomicBool::new(true));
        running.picture = Some(on.clone());
        let site = site.clone();
        spawn("hearing", move || understand(&site, id, &wish, &on));
        return running;
    }
    let site = site.clone();
    spawn("devices", move || {
        let (mut sound, mut picture, mut why) = (None, None, None);
        for a in answers.iter().take(count) {
            match a {
                Ok((true, name)) => picture = Some(name),
                Ok((false, name)) => sound = Some(name),
                Err(w) => why = Some(w),
            }
        }
        let Some(site) = site.upgrade() else { return };
        let event = match why {
            Some(w) => Held::Refused(w as u8),
            None => Held::Allowed(sound, picture),
        };
        if why.is_some() {
            site.release(id);
        }
        site.send(ToSite::Grab { id, event });
    });
    running
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.into()).stack_size(1 << 20).spawn(f);
}

fn locate(site: &Weak<Site>, id: u64, exact: bool, on: &AtomicBool) {
    let mut finder = if pretends() { None } else { Some(os::finder(exact)) };
    while on.load(Ordering::Relaxed) {
        let found = match &mut finder {
            None => Ok("47.4979,19.0402,20,,,,".to_string()),
            Some(Ok(f)) => f(),
            Some(Err(why)) => Err(*why),
        };
        let Some(site) = site.upgrade() else { return };
        match found {
            Ok(p) => site.send(ToSite::Grab { id, event: Held::Place(p) }),
            Err(why) => {
                site.release(id);
                return site.refuse(id, why);
            }
        }
        drop(site);
        for _ in 0..30 {
            if on.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// What somebody says, while it becomes a text.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    Ready,
    Sound(bool),
    Words(Vec<(String, f32)>, bool),
    #[cfg_attr(not(windows), expect(dead_code, reason = "only that system says it"))]
    Nothing,
}

fn understand(site: &Weak<Site>, id: u64, wish: &Listen, on: &AtomicBool) {
    let tell = |h: Heard| {
        let event = match h {
            Heard::Ready => Held::Allowed(Some(String::new()), None),
            Heard::Sound(on) => Held::Voice(on),
            Heard::Words(all, last) => Held::Words(all, last),
            Heard::Nothing => Held::Nothing,
        };
        if let Some(s) = site.upgrade() {
            s.send(ToSite::Grab { id, event });
        }
    };
    let end = if pretends() {
        let guess = |t: &str, last| Heard::Words(vec![(t.into(), 0.9)], last);
        [Heard::Ready, Heard::Sound(true)].into_iter().for_each(tell);
        if wish.guesses {
            tell(guess("szia", false));
        }
        [guess("szia világ", true), Heard::Sound(false)].into_iter().for_each(tell);
        while wish.goes_on && on.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    } else {
        os::understand(wish, on, &tell)
    };
    let Some(site) = site.upgrade() else { return };
    site.release(id);
    match end {
        Ok(()) => site.send(ToSite::Grab { id, event: Held::Ended(true) }),
        Err(why) => site.refuse(id, why),
    }
}

type Told = Sender<Result<(bool, String), Why>>;

/// With 16 bits, as it goes from one process to another.
pub fn packed(frames: &[Frame]) -> Vec<u8> {
    frames.iter().flatten().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect()
}

pub fn unpacked(bytes: &[u8]) -> Vec<Frame> {
    let one = |b: &[u8; 4]| [[b[0], b[1]], [b[2], b[3]]].map(|v| f32::from(i16::from_le_bytes(v)) / 32768.0);
    bytes.as_chunks::<4>().0.iter().map(one).collect()
}

pub fn send_sound(site: &Weak<Site>, id: u64, frames: &[Frame]) {
    let Some(site) = site.upgrade() else { return };
    let bytes = packed(frames);
    site.send_late(bytes.len(), MAX_LATE, ToSite::Grab { id, event: Held::Sound(Blob(bytes)) });
}

fn listen(site: &Weak<Site>, id: u64, ear: &Ear, told: &Told, stop: &Receiver<()>) {
    if pretends() {
        let _ = told.send(Ok((false, "Próbamikrofon".into())));
        let start = Instant::now();
        let mut at = 0u64;
        while let Err(RecvTimeoutError::Timeout) = stop.recv_timeout(Duration::from_millis(20)) {
            let now = start.elapsed().as_micros() as u64 * u64::from(RATE) / 1_000_000;
            let tone = |i: u64| [(i as f32 / RATE as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.3; 2];
            send_sound(site, id, &(at..now).map(tone).collect::<Vec<_>>());
            at = now;
        }
        return;
    }
    let (tx, sound) = channel::<Option<Vec<Frame>>>();
    let Some((stream, name, rate)) = microphone(&ear.device, tx) else {
        let is_there = cpal::default_host().default_input_device().is_some();
        let _ = told.send(Err(if is_there { Why::Busy } else { Why::Missing }));
        return;
    };
    let _ = told.send(Ok((false, name)));
    let mut other = Resampler::new(rate, RATE);
    let mut out = Vec::new();
    let mut cleaner = Cleaner::new(ear);
    loop {
        match sound.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(frames)) => {
                other.push(&frames, &mut out);
                // Ten milliseconds at a time, not each little piece.
                if out.len() >= RATE as usize / 100 {
                    let clean = cleaner.as_mut().map(|c| c.clean(&mut out));
                    send_sound(site, id, clean.as_ref().unwrap_or(&out));
                    if clean.is_none() {
                        out.clear();
                    }
                }
            }
            Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                if let Some(s) = site.upgrade() {
                    s.send(ToSite::Grab { id, event: Held::Ended(false) });
                }
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if !matches!(stop.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
            break;
        }
    }
    drop(stream);
}

fn microphone(wanted: &str, tx: Sender<Option<Vec<Frame>>>) -> Option<(cpal::Stream, String, u32)> {
    let host = cpal::default_host();
    let name = |d: &cpal::Device| d.description().map(|d| d.name().to_string()).unwrap_or_default();
    let known = host.input_devices().into_iter().flatten().find(|d| number(&name(d)) == wanted);
    let device = known.or_else(|| host.default_input_device())?;
    let config = device.default_input_config().ok()?;
    let (format, config) = (config.sample_format(), config.config());
    let rate = config.sample_rate;
    if config.channels == 0 || !(8_000..=192_000).contains(&rate) {
        return None;
    }
    let stream = match format {
        cpal::SampleFormat::I16 => hear::<i16>(&device, config, tx),
        cpal::SampleFormat::I32 => hear::<i32>(&device, config, tx),
        cpal::SampleFormat::U8 => hear::<u8>(&device, config, tx),
        _ => hear::<f32>(&device, config, tx),
    }?;
    stream.play().ok()?;
    Some((stream, name(&device), rate))
}

fn hear<T: cpal::SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    tx: Sender<Option<Vec<Frame>>>,
) -> Option<cpal::Stream>
where
    f32: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels);
    let lost = tx.clone();
    let take = move |data: &[T], _: &cpal::InputCallbackInfo| {
        use cpal::Sample;
        let frames = data.chunks_exact(channels).map(|c| {
            let first = f32::from_sample(c[0]);
            [first, c.get(1).map_or(first, |v| f32::from_sample(*v))]
        });
        let _ = tx.send(Some(frames.collect()));
    };
    let failed = move |e: cpal::Error| {
        use cpal::ErrorKind::{DeviceNotAvailable, HostUnavailable, StreamInvalidated};
        if matches!(e.kind(), DeviceNotAvailable | HostUnavailable | StreamInvalidated) {
            let _ = lost.send(None);
        }
    };
    device.build_input_stream(config, take, failed, Some(Duration::from_secs(2))).ok()
}

fn look(site: &Weak<Site>, id: u64, eye: &Eye, told: &Told, on: &AtomicBool) {
    let camera: Result<Box<dyn Camera>, Why> = match (pretends(), eye.screen) {
        (true, _) => Ok(Box::new(Fake { eye: eye.clone(), count: 0, start: Instant::now() })),
        (_, true) if eye.device.is_empty() => os::screen(eye),
        (_, true) => os::window(eye),
        _ => {
            let wanted = os::cameras().into_iter().find(|c| number(&c.0) == eye.device).map(|c| c.0);
            os::camera(wanted.as_deref(), eye)
        }
    };
    let mut camera = match camera {
        Ok(c) => c,
        Err(why) => return drop(told.send(Err(why))),
    };
    let _ = told.send(Ok((true, camera.name())));
    while on.load(Ordering::Relaxed) {
        let next = camera.next();
        let Some(site) = site.upgrade() else { return };
        let Some(p) = next else {
            site.send(ToSite::Grab { id, event: Held::Ended(true) });
            return;
        };
        let (w, h, size) = (p.width as u32, p.height as u32, p.data.len());
        site.send_late(size, MAX_LATE, ToSite::Grab { id, event: Held::Picture(w, h, Blob(p.data)) });
    }
}

/// A bar that goes from left to right on two colours.
struct Fake {
    eye: Eye,
    count: u32,
    start: Instant,
}

impl Camera for Fake {
    fn name(&self) -> String {
        if self.eye.screen { "Próbaképernyő".into() } else { "Próbakamera".into() }
    }

    fn next(&mut self) -> Option<Planes> {
        let due = self.start + Duration::from_secs(1) * self.count / self.eye.rate;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let (w, h) = (self.eye.width as usize & !1, self.eye.height as usize & !1);
        let at = self.count as usize * 8 % w;
        self.count += 1;
        let mut rgba = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let bar = (at..at + 16).contains(&x);
                rgba.extend(if bar {
                    [255; 4]
                } else if y < h / 2 {
                    [40, 160, 60, 255]
                } else {
                    [200, 120, 30, 255]
                });
            }
        }
        Planes::from_rgba(&rgba, w, h)
    }
}

impl Site {
    /// Lets the site use devices, which the user has allowed.
    pub fn grab(self: &Arc<Site>, id: u64, mut wish: Wanted) {
        // Only tabs can be heard, and `Share` looks after them.
        wish.sound.take_if(|_| wish.picture.as_ref().is_some_and(|p| p.screen));
        let running = open(&Arc::downgrade(self), id, wish);
        self.holds().insert(id, running);
    }

    pub fn refuse(&self, id: u64, why: Why) {
        self.send(ToSite::Grab { id, event: Held::Refused(why as u8) });
    }

    pub fn release(&self, id: u64) {
        self.holds().remove(&id);
    }

    /// Whether it hears or sees something at the moment.
    pub fn is_watching(&self) -> bool {
        self.holds().values().any(|h| h.key.is_none())
    }
}
