//! Plays one film. One thread decodes ahead, another shows each picture when
//! its time has come. Neither waits for the scripts of the page.

use super::codec::{AudioDecoder, Picture};
use super::hard::Decoder;
use super::locks::Keys;
use super::sound::{Mixer, Resampler, Stretcher, Voice};
use super::track::{TrackBuffer, common};
use super::{Broken, Part, Reader, Sample};

use crate::image::ImageData;
use bytes::Bytes;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Decoded pictures that wait to be shown.
const PICTURES: usize = 5;
/// So much sound is decoded ahead.
const SOUND: i64 = 300_000;
/// Enough to go on after a break, and enough to say that nothing will break.
const SHORT: i64 = 30_000;
const RESUME: i64 = 400_000;
const ENOUGH: i64 = 3_000_000;
/// A picture that has to be shown so soon would come too late, together with
/// those that wait for it. If no other needs it, it is left out.
const SOON: i64 = 45_000;
/// From so many bytes on, what was played some time ago is let go. Pages
/// see that in `buffered` and load it again after a jump back.
const PLENTY: [usize; 2] = [12 << 20, 2 << 20];
/// Compressed bytes of one film. More is refused, as in other browsers, and
/// players then load less ahead. Two minutes of 1080p.
const MAX_BYTES: [usize; 2] = [64 << 20, 8 << 20];
/// The same for pictures larger than that: 20 seconds of 4K.
const MAX_LARGE: usize = 120 << 20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// How much is there, as the numbers of `readyState`.
    Ready(u8),
    Size(u32, u32),
    Seeked,
    Ended,
    Failed,
    /// The file on the net has arrived a bit more, or completely.
    Loaded(bool),
    Duration,
    /// The film says something about keys, see `take_notes`.
    Locked,
    /// It cannot go on without a key.
    NeedsKey,
}

/// What the controls over a film show, all times in seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bar {
    pub shown: bool,
    pub paused: bool,
    pub time: f64,
    pub duration: f64,
    pub loaded: f64,
    pub volume: f64,
    pub full: bool,
    /// There are no pictures.
    pub is_sound: bool,
}

/// Something that is said now, to be read over the film.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub text: String,
    /// The line, counted from the end if it is negative, or a part of the
    /// height; without one it is as low as possible.
    pub line: Option<Line>,
    /// Where it is from the left and how wide it may be, both of 100.
    pub position: f32,
    pub size: f32,
    /// 0 is left and 1 right.
    pub align: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    Number(i32),
    Percent(f32),
}

/// The picture that is on the page now.
#[derive(Default)]
pub struct Surface {
    now: Mutex<Option<Arc<Picture>>>,
    pub bar: Mutex<Option<Bar>>,
    pub said: Mutex<Vec<Said>>,
    /// Another picture until the film begins.
    poster: Mutex<Option<Arc<ImageData>>>,
    begun: AtomicBool,
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Surface")
    }
}

impl Surface {
    pub fn picture(&self) -> Option<Arc<Picture>> {
        lock(&self.now).clone()
    }

    /// Something that comes from elsewhere.
    pub fn show(&self, p: Picture) {
        *lock(&self.now) = Some(Arc::new(p));
        self.begun.store(true, Ordering::Relaxed);
    }

    pub fn set_poster(&self, image: Option<Arc<ImageData>>) {
        *lock(&self.poster) = image;
    }

    pub fn poster(&self) -> Option<Arc<ImageData>> {
        if self.begun.load(Ordering::Relaxed) { None } else { lock(&self.poster).clone() }
    }

    pub fn said(&self) -> Vec<Said> {
        lock(&self.said).clone()
    }

    pub fn bar(&self) -> Option<Bar> {
        *lock(&self.bar)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where samples come in: a `SourceBuffer`, or the file.
struct Feed {
    id: u64,
    /// Away while it reads outside of the lock.
    reader: Option<Reader>,
    video: Option<TrackBuffer>,
    audio: Option<TrackBuffer>,
    /// Numbers in the file with what they became here.
    tracks: Vec<(u64, bool, u64)>,
    offset: i64,
    window: (i64, i64),
    /// Each part follows the one before, whatever its times say.
    sequence: bool,
    /// The next sample decides about the offset.
    fresh: bool,
    /// Up to where parts have come.
    end: i64,
}

struct Shown {
    pts: i64,
    picture: Arc<Picture>,
}

struct State {
    feeds: Vec<Feed>,
    duration: Option<i64>,
    /// Nothing more will come.
    finished: bool,
    paused: bool,
    stalled: bool,
    seeking: bool,
    ended: bool,
    failed: bool,
    visible: bool,
    speed: f64,
    /// Where it stands, or stood when the clock was started.
    place: i64,
    /// Runs without sound since then.
    since: Option<Instant>,
    /// Sound is the clock.
    by_ear: bool,
    ready: u8,
    size: (u32, u32),
    frames: VecDeque<Shown>,
    /// The time of the picture on the page.
    on_page: Option<i64>,
    /// Changes when decoding has to begin at another place.
    video_turn: u64,
    audio_turn: u64,
    /// Decoded up to here for the current turn.
    video_done: bool,
    /// No picture will come any more that is shown before this.
    sure: i64,
    audio_done: bool,
    shown: u64,
    dropped: u64,
    pool: Vec<Picture>,
    keys: Arc<Keys>,
    /// What the film said about keys.
    notes: Vec<(&'static str, Bytes)>,
    /// Pictures and sound wait for a key.
    thirsty: (bool, bool),
    quit: bool,
    next_feed: u64,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    voice: Arc<Voice>,
    surface: Arc<Surface>,
    tell: Box<dyn Fn(Event) + Send + Sync>,
    /// There is a new picture.
    show: Box<dyn Fn() + Send + Sync>,
}

/// Dropping it ends the film.
pub struct Player(Arc<Shared>);

/// For threads that fill it. They do not keep it alive.
pub struct Filler(std::sync::Weak<Shared>);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub time: i64,
    pub duration: Option<i64>,
    pub ready: u8,
    pub size: (u32, u32),
    pub seeking: bool,
    pub ended: bool,
    pub shown: u64,
    pub dropped: u64,
    /// The time of the picture on the page.
    pub on_page: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Broken,
    /// There is no room before something is taken away.
    Full,
}

impl State {
    fn running(&self) -> bool {
        !self.paused && !self.stalled && !self.seeking && !self.ended && !self.failed
    }

    /// Whether nothing can come before this picture any more. They are
    /// decoded in another order than they are shown.
    fn is_sure(&self, i: usize) -> bool {
        self.video_done || self.frames.len() >= PICTURES || self.frames[i].pts <= self.sure
    }

    /// Decodes from the last key on what comes next.
    fn begin_again(&mut self) {
        self.video_turn += 1;
        (self.sure, self.video_done) = (i64::MIN, false);
        self.frames.clear();
    }

    fn feed(&mut self, id: u64) -> Option<&mut Feed> {
        self.feeds.iter_mut().find(|f| f.id == id)
    }

    fn video(&mut self) -> Option<&mut TrackBuffer> {
        self.feeds.iter_mut().find_map(|f| f.video.as_mut())
    }

    fn audio(&mut self) -> Option<&mut TrackBuffer> {
        self.feeds.iter_mut().find_map(|f| f.audio.as_mut())
    }

    /// Up to where everything is here, without a break from `time` on.
    fn end_at(&mut self, time: i64) -> Option<i64> {
        let finished = self.finished;
        let mut end = None;
        for t in self.feeds.iter_mut().flat_map(|f| [f.video.as_mut(), f.audio.as_mut()]).flatten() {
            let top = t.ranges().last().map_or(0, |r| r.1);
            let own = match t.end_at(time) {
                // One track may be a bit shorter than the other.
                None if finished && time >= top => continue,
                own => own?,
            };
            if finished && own >= top {
                continue;
            }
            end = Some(end.map_or(own, |e: i64| e.min(own)));
        }
        Some(end.unwrap_or(i64::MAX))
    }

    /// The end of the last sample.
    fn top(&mut self) -> i64 {
        let all = self.feeds.iter_mut().flat_map(|f| [f.video.as_mut(), f.audio.as_mut()]).flatten();
        all.filter_map(|t| t.ranges().last().map(|r| r.1)).max().unwrap_or(0)
    }
}

impl Shared {
    fn now(&self, s: &State) -> i64 {
        let t = match s.since {
            _ if !s.running() => return s.place,
            _ if s.by_ear => self.voice.time().unwrap_or(s.place).max(s.place),
            Some(since) => s.place + (since.elapsed().as_secs_f64() * 1e6 * s.speed) as i64,
            None => s.place,
        };
        s.duration.map_or(t, |d| t.min(d))
    }

    /// Changes something the clock depends on.
    fn change<T>(&self, s: &mut State, f: impl FnOnce(&mut State) -> T) -> T {
        let (was, now) = (s.running(), self.now(s));
        s.place = now;
        let r = f(s);
        let is = s.running();
        if was && !is && s.by_ear && !s.seeking {
            // What was mixed already is still heard.
            let mixed = self.voice.mixed();
            if mixed - now < 200_000 {
                s.place = s.place.max(mixed);
            }
        }
        s.since = is.then(Instant::now);
        if was != is {
            self.voice.run(is);
        }
        self.wake.notify_all();
        r
    }

    fn set_ready(&self, s: &mut State, ready: u8) {
        if s.ready != ready {
            s.ready = ready;
            (self.tell)(Event::Ready(ready));
        }
    }

    /// Looks at what is here and stops or starts accordingly.
    fn judge(&self, s: &mut State) {
        if s.ready == 0 || s.failed {
            return;
        }
        if s.by_ear && s.audio_done && self.voice.waiting() == 0 {
            // The sound is over, but not the pictures.
            self.change(s, |s| s.by_ear = false);
        }
        let now = self.now(s);
        let end = s.end_at(now);
        let last = s.duration.filter(|_| s.finished);
        // Pictures and sound have to be decoded before anything can begin.
        let has_video = s.video().is_some();
        let has_audio = s.audio().is_some();
        let first = !has_video || !s.visible || s.on_page.is_some() || s.video_done && s.frames.is_empty();
        let ears = !has_audio || s.audio_done || self.voice.waiting() > 0;
        let primed = first && ears;
        let dry = s.thirsty.0 && s.frames.len() < 2 || s.thirsty.1 && self.voice.waiting() == 0;
        let ready = match end {
            None => 1,
            Some(_) if dry => 1 + u8::from(primed),
            Some(_) if !primed && s.seeking => 1,
            Some(e) if e == i64::MAX || e - now >= ENOUGH || s.duration.is_some_and(|d| e + 50_000 >= d) => 4,
            Some(e) if e - now >= if s.ready >= 3 && !s.stalled { SHORT } else { RESUME } => 3,
            Some(_) => 2,
        };
        if s.seeking && ready >= 2 && primed {
            self.change(s, |s| s.seeking = false);
            self.set_ready(s, ready);
            (self.tell)(Event::Seeked);
        }
        self.set_ready(s, ready);
        if !s.seeking && !s.ended && last.is_some_and(|l| now + 20_000 >= l) && !s.paused {
            self.change(s, |s| {
                s.ended = true;
                s.place = last.unwrap_or(s.place);
            });
            (self.tell)(Event::Ended);
            return;
        }
        let is_short = match end {
            None => true,
            Some(_) if dry => true,
            Some(e) => e != i64::MAX && e - now < if s.stalled { RESUME } else { SHORT },
        };
        if is_short != s.stalled && !s.seeking && !s.ended {
            self.change(s, |s| s.stalled = is_short);
        }
    }

    // ---- Decoding ----

    fn decode(self: Arc<Self>) {
        let mut w = Work::default();
        let _blocks = super::blocks::Playing::new();
        loop {
            let mut s = lock(&self.state);
            if s.quit {
                return;
            }
            self.judge(&mut s);
            let was = s.thirsty;
            let job = w.plan(&self, &mut s);
            if s.thirsty != was {
                if s.thirsty != (false, false) && was == (false, false) {
                    (self.tell)(Event::NeedsKey);
                }
                self.judge(&mut s);
            }
            let keys = s.keys.clone();
            match job {
                Job::Rest => {
                    if s.paused {
                        super::blocks::release();
                    }
                    let wait = Duration::from_millis(if s.running() { 40 } else { 250 });
                    drop(self.wake.wait_timeout(s, wait).unwrap_or_else(PoisonError::into_inner));
                }
                Job::Video(mut sample, info, from) => {
                    unlock(&mut sample, &keys);
                    let pool = std::mem::take(&mut s.pool);
                    drop(s);
                    w.video(&self, sample, info, from, pool);
                }
                Job::Finish(from) => {
                    drop(s);
                    w.finish(&self, from);
                }
                Job::Audio(mut sample, info, from) => {
                    drop(s);
                    unlock(&mut sample, &keys);
                    w.audio(&self, sample, info, from);
                }
            }
        }
    }

    // ---- Showing ----

    fn present(self: Arc<Self>) {
        loop {
            let mut s = lock(&self.state);
            if s.quit {
                return;
            }
            let now = self.now(&s);
            let running = s.running();
            while s.frames.len() > 1 && s.frames[1].pts <= now && s.is_sure(1) {
                if let Some(f) = s.frames.pop_front() {
                    if s.on_page != Some(f.pts) {
                        s.dropped += 1;
                    }
                    s.pool.extend(Arc::try_unwrap(f.picture).ok());
                    self.wake.notify_all();
                }
            }
            // After a jump the first picture is shown whatever its time is.
            let due = |f: &Shown| f.pts <= now || !running;
            let new = s.frames.front().filter(|f| s.on_page != Some(f.pts) && due(f) && s.is_sure(0));
            if let Some((pts, picture)) = new.map(|f| (f.pts, f.picture.clone())) {
                s.on_page = Some(pts);
                s.shown += 1;
                let size = (picture.width as u32, picture.height as u32);
                if s.size != size {
                    s.size = size;
                }
                let old = lock(&self.surface.now).replace(picture);
                s.pool.extend(old.and_then(|p| Arc::try_unwrap(p).ok()));
                s.pool.truncate(2);
                drop(s);
                (self.show)();
                continue;
            }
            let next = s.frames.iter().map(|f| f.pts).find(|p| *p > now).filter(|_| running);
            let speed = s.speed;
            let wait = next.map(|p| Duration::from_secs_f64((p - now) as f64 / 1e6 / speed.max(0.05)));
            match wait {
                // Waiting for a signal is less exact than sleeping: on Windows
                // it may take 16 ms longer.
                Some(w) if w < Duration::from_millis(30) => {
                    drop(s);
                    std::thread::sleep(w.max(Duration::from_micros(500)));
                }
                w => {
                    let w = w.map_or(Duration::from_millis(200), |w| w - Duration::from_millis(20));
                    drop(
                        self.wake
                            .wait_timeout(s, w.min(Duration::from_millis(200)))
                            .unwrap_or_else(PoisonError::into_inner),
                    );
                }
            }
        }
    }
}

/// Without the right key it stays as it is, and decoders see that it is broken.
fn unlock(s: &mut Sample, keys: &Keys) {
    let Some(l) = s.lock.take() else { return };
    s.data = keys.get(&l.key).and_then(|k| l.open(k, &s.data)).unwrap_or_default();
}

enum Job {
    Rest,
    /// A sample, what its decoder needs if it is another one, and the time
    /// from which on it counts.
    Video(Sample, Option<super::Track>, i64),
    /// No more samples: the pictures that the decoder still has.
    Finish(i64),
    Audio(Sample, Option<super::Track>, i64),
}

/// What the decoding thread knows for itself.
#[derive(Default)]
struct Work {
    video: Option<(u64, Decoder)>,
    /// Times and lengths of samples whose pictures have not come yet.
    lengths: Vec<(i64, i64)>,
    /// It gave all it had, and has to begin again for more.
    is_drained: bool,
    /// The graphics card has failed; our own decoder does the rest.
    no_machines: bool,
    video_turn: u64,
    /// The next sample, and the time that has to be reached.
    video_at: Option<(i64, i64)>,
    audio: Option<(u64, AudioDecoder)>,
    audio_turn: u64,
    audio_at: Option<(i64, i64)>,
    chain: Option<(u32, Resampler, Stretcher)>,
    /// Frames per second that the chain delivers.
    rate: u32,
    speed: f64,
    /// Broken samples one after the other.
    errors: u32,
}

impl Work {
    fn plan(&mut self, p: &Shared, s: &mut State) -> Job {
        let now = p.now(s);
        if self.chain.is_some() && self.rate != p.voice.rate() {
            s.audio_turn += 1;
        }
        if self.audio_turn != s.audio_turn {
            (self.audio_turn, self.audio_at, self.chain, self.speed) = (s.audio_turn, None, None, s.speed);
            self.audio.iter_mut().for_each(|d| d.1.reset());
            p.voice.restart(now, s.speed);
        }
        if self.video_turn != s.video_turn {
            (self.video_turn, self.video_at, self.is_drained) = (s.video_turn, None, false);
            self.lengths.clear();
            self.video.iter_mut().for_each(|d| d.1.reset());
        }
        if s.failed {
            return Job::Rest;
        }
        let finished = s.finished;
        let keys = s.keys.clone();
        let is_shut = |x: &Sample| x.lock.as_ref().is_some_and(|l| !keys.contains_key(&l.key));
        let ahead = p.voice.waiting() as f64 * 1e6 / f64::from(p.voice.rate()) * s.speed;
        if (ahead as i64) < SOUND {
            let started = self.audio_at;
            let mut job = None;
            let mut shut = false;
            if let Some(t) = s.audio() {
                let found = match started {
                    Some((dts, _)) => t.at_or_after(dts).map(|(k, x)| (k, x.clone())),
                    // Sound that was heard a moment ago helps the decoder.
                    None => t.at_or_after(now - 40_000).map(|(k, x)| (k, x.clone())),
                };
                let from = started.map_or(now, |a| a.1);
                shut = found.as_ref().is_some_and(|f| is_shut(&f.1));
                match found {
                    Some((_, x)) if shut => drop(x),
                    Some((k, x)) if x.pts <= from + 200_000 => {
                        self.audio_at = Some((k + 1, x.pts + x.duration));
                        let info = self.audio.as_ref().is_none_or(|d| d.0 != x.track);
                        let info = info.then(|| t.infos.get(x.track as usize).cloned()).flatten();
                        job = Some(Job::Audio(x, info, from));
                    }
                    found => {
                        s.audio_done = finished && found.is_none();
                    }
                }
            }
            s.thirsty.1 = shut;
            if let Some(j) = job {
                s.audio_done = false;
                return j;
            }
        }
        let running = s.running();
        if s.visible && s.frames.len() < PICTURES {
            let at = self.video_at;
            let (mut job, mut again, mut is_over, mut left_out) = (None, false, false, 0);
            let mut shut = false;
            if let Some(t) = s.video() {
                let mut at = at;
                if at.is_none() {
                    at = t.start_for(now).map(|k| (k, now));
                }
                // Too slow: go on where it can catch up.
                if let Some((dts, from)) = at
                    && let Some((k, x)) = t.next_key(dts).filter(|(k, x)| *k > dts && x.pts <= now)
                    && now - dts > 700_000
                {
                    let _ = x;
                    left_out += t.count(dts, k);
                    at = Some((k, from.max(now)));
                }
                while running
                    && let Some((dts, from)) = at
                    && let Some((k, x)) = t.at_or_after(dts).filter(|(_, x)| x.pts < now + SOON && x.pts >= from)
                    && t.is_spare(x)
                {
                    left_out += 1;
                    at = Some((k + 1, from));
                }
                if left_out > 0 {
                    self.video_at = at;
                }
                let found = at.and_then(|(dts, from)| t.at_or_after(dts).map(|(k, x)| (k, from, x.clone())));
                shut = found.as_ref().is_some_and(|f| is_shut(&f.2));
                match found {
                    // A hole: wait until it is filled.
                    Some((_, from, x)) if x.dts > from.max(now) + 1_500_000 => {}
                    Some(_) if shut => {}
                    // It has to begin again at a key.
                    Some(_) if self.is_drained => again = true,
                    Some((k, from, x)) => {
                        self.video_at = Some((k + 1, from));
                        let info = self.video.as_ref().is_none_or(|d| d.0 != x.track);
                        let info = info.then(|| t.infos.get(x.track as usize).cloned()).flatten();
                        job = Some(Job::Video(x, info, from));
                    }
                    None => {
                        is_over = finished;
                        s.video_done &= finished;
                    }
                }
            }
            s.thirsty.0 = shut;
            // Pages want to know, as they may choose a smaller film.
            s.dropped += left_out as u64;
            if again {
                s.begin_again();
                return self.plan(p, s);
            }
            if is_over {
                if self.video.as_ref().is_some_and(|d| d.1.is_late()) && !self.is_drained {
                    return Job::Finish(self.video_at.map_or(now, |a| a.1));
                }
                s.video_done = true;
            }
            if let Some(j) = job {
                s.video_done = false;
                return j;
            }
        }
        Job::Rest
    }

    fn failed(&mut self, p: &Shared) {
        self.errors += 1;
        // A broken place is skipped; a broken film is not.
        if self.errors > 60 {
            let mut s = lock(&p.state);
            p.change(&mut s, |s| s.failed = true);
            (p.tell)(Event::Failed);
        }
    }

    /// Another way, from the last key before the place in the film.
    fn without_machines(&mut self, p: &Shared) {
        (self.no_machines, self.video) = (true, None);
        let mut s = lock(&p.state);
        s.begin_again();
        p.wake.notify_all();
    }

    fn finish(&mut self, p: &Shared, from: i64) {
        let Some((_, d)) = &mut self.video else { return };
        let is_foreign = d.is_foreign();
        let rest = match d.finish() {
            Err(Broken) if is_foreign => return self.without_machines(p),
            rest => rest.unwrap_or_default(),
        };
        self.is_drained = true;
        self.put(p, rest, from);
    }

    /// Hands pictures over that are not all before `from`.
    fn put(&mut self, p: &Shared, all: Vec<(i64, Picture)>, from: i64) {
        let mut s = lock(&p.state);
        let is_now = s.video_turn == self.video_turn;
        for (pts, picture) in all {
            let at = self.lengths.iter().position(|l| l.0 == pts);
            let end = at.map_or(i64::MAX, |i| pts + self.lengths.swap_remove(i).1);
            if !is_now || end <= from {
                s.pool.push(picture);
                continue;
            }
            let new = Shown { pts, picture: Arc::new(picture) };
            let at = s.frames.iter().position(|f| f.pts > new.pts).unwrap_or(s.frames.len());
            s.frames.insert(at, new);
        }
        p.wake.notify_all();
    }

    fn video(&mut self, p: &Shared, x: Sample, info: Option<super::Track>, from: i64, pool: Vec<Picture>) {
        if let Some(t) = info {
            // The old one may still have some.
            let rest = self.video.as_mut().map(|d| d.1.finish());
            self.put(p, rest.and_then(Result::ok).unwrap_or_default(), from);
            self.lengths.clear();
            self.video = Decoder::new(&t, !self.no_machines).ok().map(|d| (x.track, d));
        }
        let Some((_, d)) = &mut self.video else { return self.failed(p) };
        pool.into_iter().for_each(|f| d.recycle(f));
        let (is_late, is_foreign) = (d.is_late(), d.is_foreign());
        // Some samples never show anything.
        if self.lengths.len() > 64 {
            self.lengths.remove(0);
        }
        self.lengths.push((x.pts, x.duration));
        let pictures = match d.decode(&x) {
            Ok(all) => all,
            Err(Broken) if is_foreign => return self.without_machines(p),
            Err(Broken) => return self.failed(p),
        };
        self.errors = 0;
        {
            let mut s = lock(&p.state);
            if s.video_turn == self.video_turn {
                // Machines give them in the order in which they are shown.
                let last = pictures.iter().map(|p| p.0).max();
                s.sure = if is_late { last.unwrap_or(s.sure) } else { x.dts + x.duration };
                p.wake.notify_all();
            }
        }
        self.put(p, pictures, from);
    }

    fn audio(&mut self, p: &Shared, x: Sample, info: Option<super::Track>, from: i64) {
        if let Some(t) = info {
            self.audio = AudioDecoder::new(&t).ok().map(|d| (x.track, d));
        }
        let Some((_, d)) = &mut self.audio else { return self.failed(p) };
        let sound = match d.decode(&x) {
            Ok(a) => a,
            Err(Broken) => return self.failed(p),
        };
        self.errors = 0;
        if sound.samples.is_empty() {
            return;
        }
        if self.chain.is_none() {
            self.rate = p.voice.rate();
        }
        let rate = self.rate;
        if self.chain.as_ref().is_none_or(|c| c.0 != sound.rate) {
            self.chain = Some((sound.rate, Resampler::new(sound.rate, rate), Stretcher::new(self.speed, rate)));
        }
        let Some((_, resampler, stretcher)) = &mut self.chain else { return };
        // Nobody wants to hear what was before.
        let early = ((from - x.pts).max(0) as f64 * f64::from(sound.rate) / 1e6) as usize;
        let samples = if early > 1 { &sound.samples[early.min(sound.samples.len())..] } else { &sound.samples[..] };
        let (mut same, mut out) = (Vec::with_capacity(samples.len() * 2), Vec::new());
        // Silence where the file has a small hole.
        let hole = ((x.pts - from).clamp(0, 200_000) as f64 * f64::from(sound.rate) / 1e6) as usize;
        if hole > sound.rate as usize / 200 {
            resampler.push(&vec![[0.0; 2]; hole], &mut same);
        }
        resampler.push(samples, &mut same);
        stretcher.push(&same, &mut out);
        let s = lock(&p.state);
        if s.audio_turn == self.audio_turn {
            p.voice.push(&out);
        }
    }
}

impl Player {
    pub fn new(
        (mixer, tab): (&Arc<Mixer>, u64),
        surface: Arc<Surface>,
        tell: impl Fn(Event) + Send + Sync + 'static,
        show: impl Fn() + Send + Sync + 'static,
    ) -> Player {
        let state = State {
            feeds: Vec::new(),
            duration: None,
            finished: false,
            paused: true,
            stalled: false,
            seeking: false,
            ended: false,
            failed: false,
            visible: true,
            speed: 1.0,
            place: 0,
            since: None,
            by_ear: false,
            ready: 0,
            size: (0, 0),
            frames: VecDeque::new(),
            on_page: None,
            video_turn: 1,
            audio_turn: 1,
            video_done: false,
            sure: i64::MIN,
            audio_done: false,
            shown: 0,
            dropped: 0,
            pool: Vec::new(),
            keys: Arc::default(),
            notes: Vec::new(),
            thirsty: (false, false),
            quit: false,
            next_feed: 1,
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            wake: Condvar::new(),
            voice: mixer.voice(tab),
            surface,
            tell: Box::new(tell),
            show: Box::new(show),
        });
        Player(shared)
    }

    /// The threads only exist once there is something to play.
    fn work(shared: &Arc<Shared>) {
        for (name, f) in [("decode", Shared::decode as fn(Arc<Shared>)), ("present", Shared::present)] {
            let s = shared.clone();
            let _ = std::thread::Builder::new().name(name.into()).stack_size(2 << 20).spawn(move || f(s));
        }
    }

    pub fn filler(&self) -> Filler {
        Filler(Arc::downgrade(&self.0))
    }

    pub fn play(&self) {
        let mut s = lock(&self.0.state);
        if s.ended {
            drop(s);
            self.seek(0);
            s = lock(&self.0.state);
        }
        self.0.surface.begun.store(true, Ordering::Relaxed);
        self.0.change(&mut s, |s| s.paused = false);
    }

    pub fn pause(&self) {
        let mut s = lock(&self.0.state);
        self.0.change(&mut s, |s| s.paused = true);
    }

    pub fn seek(&self, time: i64) {
        let mut s = lock(&self.0.state);
        self.0.surface.begun.store(true, Ordering::Relaxed);
        let time = time.clamp(0, s.duration.unwrap_or(i64::MAX / 4));
        self.0.change(&mut s, |s| {
            (s.seeking, s.ended, s.stalled) = (true, false, false);
            s.place = time;
            s.by_ear = s.audio().is_some();
            s.frames.clear();
            s.on_page = None;
            s.sure = i64::MIN;
            (s.video_done, s.audio_done) = (false, false);
            s.video_turn += 1;
            s.audio_turn += 1;
        });
        if s.ready > 1 {
            self.0.set_ready(&mut s, 1);
        }
    }

    pub fn set_speed(&self, speed: f64) {
        let mut s = lock(&self.0.state);
        self.0.change(&mut s, |s| {
            s.speed = speed.clamp(0.0625, 16.0);
            s.audio_turn += 1;
        });
    }

    pub fn set_tap(&self, t: Arc<super::graph::Tap>) {
        self.0.voice.set_tap(t);
    }

    /// Another loudspeaker for it.
    pub fn set_speaker(&self, m: &Arc<Mixer>) {
        self.0.voice.move_to(m);
    }

    pub fn set_volume(&self, v: f32) {
        self.0.voice.set_volume(v);
    }

    /// Nobody looks: only the sound goes on.
    pub fn set_visible(&self, on: bool) {
        let mut s = lock(&self.0.state);
        if std::mem::replace(&mut s.visible, on) != on {
            s.frames.clear();
            s.video_turn += 1;
            s.on_page = None;
            s.sure = i64::MIN;
            self.0.wake.notify_all();
        }
    }

    /// Opens what is locked with these keys. Has to be called again when there
    /// are others.
    pub fn set_keys(&self, keys: Arc<Keys>) {
        lock(&self.0.state).keys = keys;
        self.0.wake.notify_all();
    }

    /// What the film said about its keys since the last time.
    pub fn take_notes(&self) -> Vec<(&'static str, Bytes)> {
        std::mem::take(&mut lock(&self.0.state).notes)
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = lock(&self.0.state);
        Snapshot {
            time: self.0.now(&s),
            duration: s.duration,
            ready: s.ready,
            size: s.size,
            seeking: s.seeking,
            ended: s.ended,
            shown: s.shown,
            dropped: s.dropped,
            on_page: s.on_page,
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let mut s = lock(&self.0.state);
        s.quit = true;
        self.0.voice.run(false);
        self.0.wake.notify_all();
    }
}

/// Everything about filling works with a player as well as from afar.
impl Player {
    pub fn add_feed(&self) -> u64 {
        add_feed(&self.0)
    }

    pub fn drop_feed(&self, id: u64) {
        let mut s = lock(&self.0.state);
        s.feeds.retain(|f| f.id != id);
        self.0.wake.notify_all();
    }

    pub fn append(&self, id: u64, bytes: &[u8]) -> Result<(), Refusal> {
        append(&self.0, id, bytes)
    }

    /// The parser forgets half of a piece.
    pub fn reset_feed(&self, id: u64) {
        if let Some(f) = lock(&self.0.state).feed(id) {
            f.reader.iter_mut().for_each(Reader::reset);
            f.fresh = true;
            f.video.iter_mut().chain(&mut f.audio).for_each(TrackBuffer::new_group);
        }
    }

    pub fn set_offset(&self, id: u64, offset: i64, window: (i64, i64)) {
        if let Some(f) = lock(&self.0.state).feed(id) {
            if f.offset != offset {
                f.video.iter_mut().chain(&mut f.audio).for_each(TrackBuffer::new_group);
            }
            if f.offset != offset {
                (f.fresh, f.end) = (true, offset);
            }
            (f.offset, f.window) = (offset, window);
        }
    }

    pub fn set_sequence(&self, id: u64, on: bool) {
        if let Some(f) = lock(&self.0.state).feed(id) {
            (f.sequence, f.fresh) = (on, on);
        }
    }

    pub fn offset(&self, id: u64) -> Option<i64> {
        lock(&self.0.state).feed(id).map(|f| f.offset)
    }

    pub fn has_started(&self, id: u64) -> bool {
        lock(&self.0.state).feed(id).is_some_and(|f| f.video.is_some() || f.audio.is_some())
    }

    /// Whether so many bytes find no room, even without what was played.
    pub fn is_full(&self, id: u64, bytes: usize) -> bool {
        let mut s = lock(&self.0.state);
        let now = self.0.now(&s);
        s.feed(id).is_some_and(|f| !make_room(f, now, bytes))
    }

    pub fn remove(&self, id: u64, from: i64, to: i64) {
        if let Some(f) = lock(&self.0.state).feed(id) {
            f.video.iter_mut().chain(&mut f.audio).for_each(|t| t.cut(from, to));
        }
        self.0.wake.notify_all();
    }

    /// What one feed has, or what can be played.
    pub fn buffered(&self, id: Option<u64>) -> Vec<(i64, i64)> {
        let mut s = lock(&self.0.state);
        let finished = s.finished;
        let mut all: Option<Vec<(i64, i64)>> = None;
        let top = s.top();
        let feeds = s.feeds.iter_mut().filter(|f| id.is_none_or(|id| f.id == id));
        for t in feeds.flat_map(|f| [f.video.as_mut(), f.audio.as_mut()]).flatten() {
            let mut own = t.ranges().to_vec();
            if finished && let Some(l) = own.last_mut() {
                l.1 = top;
            }
            all = Some(match all {
                Some(a) => common(&a, &own),
                None => own,
            });
        }
        all.unwrap_or_default()
    }

    pub fn set_duration(&self, d: Option<i64>) {
        let mut s = lock(&self.0.state);
        self.0.change(&mut s, |s| s.duration = d);
        (self.0.tell)(Event::Duration);
    }

    pub fn finish(&self, on: bool) {
        finish(&self.0, on, false);
    }
}

impl Filler {
    pub fn add_feed(&self) -> Option<u64> {
        self.0.upgrade().map(|s| add_feed(&s))
    }

    /// `None` when nobody plays it any more.
    pub fn append(&self, id: u64, bytes: &[u8]) -> Option<Result<(), Refusal>> {
        self.0.upgrade().map(|s| append(&s, id, bytes))
    }

    pub fn add(&self, id: u64, parts: Vec<Part>) -> Option<()> {
        let s = self.0.upgrade()?;
        let mut state = lock(&s.state);
        take_in(&s, &mut state, id, parts);
        Some(())
    }

    pub fn finish(&self, on: bool) {
        if let Some(s) = self.0.upgrade() {
            finish(&s, on, true);
        }
    }

    pub fn tell(&self, e: Event) {
        if let Some(s) = self.0.upgrade() {
            if e == Event::Failed {
                let mut state = lock(&s.state);
                s.change(&mut state, |s| s.failed = true);
            }
            (s.tell)(e);
        }
    }

    /// Where it is, where it can go without a break, and whether it jumps.
    pub fn need(&self) -> Option<(i64, Option<i64>, bool)> {
        let s = self.0.upgrade()?;
        let mut state = lock(&s.state);
        if state.quit {
            return None;
        }
        let (now, seeking, finished) = (s.now(&state), state.seeking, state.finished);
        let mut end: Option<i64> = None;
        for t in state.feeds.iter_mut().flat_map(|f| [f.video.as_mut(), f.audio.as_mut()]).flatten() {
            if finished && t.ranges().last().is_some_and(|r| now + 100_000 >= r.1) {
                end = end.or(Some(now));
                continue;
            }
            let Some(own) = t.end_at(now) else { return Some((now, None, seeking)) };
            end = Some(end.map_or(own, |e| e.min(own)));
        }
        Some((now, end, seeking))
    }

    /// Waits, but not when somebody jumps.
    pub fn rest(&self, time: Duration) {
        let Some(s) = self.0.upgrade() else { return };
        let state = lock(&s.state);
        let turn = state.video_turn;
        drop(s.wake.wait_timeout_while(state, time, |s| !s.quit && s.video_turn == turn));
    }

    /// Lets go of what was played, and of everything on a jump.
    pub fn forget(&self, before: i64, all: bool) {
        let Some(s) = self.0.upgrade() else { return };
        let mut state = lock(&s.state);
        for t in state.feeds.iter_mut().flat_map(|f| [f.video.as_mut(), f.audio.as_mut()]).flatten() {
            if all {
                t.cut(i64::MIN / 2, i64::MAX);
                t.new_group();
            } else {
                t.evict(before, 0);
            }
        }
    }
}

fn add_feed(s: &Arc<Shared>) -> u64 {
    let mut s = lock(&s.state);
    let id = s.next_feed;
    s.next_feed += 1;
    s.feeds.push(Feed {
        id,
        reader: None,
        video: None,
        audio: None,
        tracks: Vec::new(),
        offset: 0,
        window: (0, i64::MAX),
        sequence: false,
        fresh: false,
        end: 0,
    });
    id
}

/// `about`: what the film said about its length before is good enough.
fn finish(shared: &Arc<Shared>, on: bool, about: bool) {
    let mut s = lock(&shared.state);
    s.finished = on;
    if on {
        let top = s.top();
        let near = s.duration.is_some_and(|d| (d - top).abs() < if about { 500_000 } else { 1 });
        if top > 0 && !near {
            shared.change(&mut s, |s| s.duration = Some(top));
            (shared.tell)(Event::Duration);
        }
    }
    shared.wake.notify_all();
}

/// Lets go of what was played until so many bytes find room.
fn make_room(f: &mut Feed, now: i64, bytes: usize) -> bool {
    [&mut f.video, &mut f.audio].into_iter().zip(MAX_BYTES.into_iter().zip(PLENTY)).all(|(t, (limit, plenty))| {
        let Some(t) = t else { return true };
        let is_large = t.infos.last().is_some_and(|i| i.codec.is_video() && i.size.0.max(i.size.1) > 2048);
        let limit = if is_large { MAX_LARGE } else { limit };
        t.evict(now - 15_000_000, plenty);
        let room = limit.saturating_sub(bytes);
        if t.bytes() > room {
            t.evict(now, room);
        }
        t.bytes() <= room
    })
}

fn append(shared: &Arc<Shared>, id: u64, bytes: &[u8]) -> Result<(), Refusal> {
    let mut reader = {
        let mut s = lock(&shared.state);
        let now = shared.now(&s);
        let Some(f) = s.feed(id) else { return Err(Refusal::Broken) };
        if !make_room(f, now, bytes.len()) {
            return Err(Refusal::Full);
        }
        f.reader.take()
    };
    if reader.is_none() || Reader::detect(bytes).is_some() {
        // A new beginning, perhaps of another kind.
        reader = Some(Reader::detect(bytes).ok_or(Refusal::Broken)?);
    }
    let mut parts = Vec::new();
    let result = reader.as_mut().map_or(Err(Broken), |r| r.push(bytes, &mut parts));
    let mut s = lock(&shared.state);
    if let Some(f) = s.feed(id) {
        f.reader = reader;
    }
    take_in(shared, &mut s, id, parts);
    result.map_err(|Broken| Refusal::Broken)
}

/// Puts what a reader found where it belongs.
fn take_in(shared: &Arc<Shared>, s: &mut State, id: u64, parts: Vec<Part>) {
    let (mut length, mut notes) = (None, Vec::new());
    let mut first = false;
    let was = (s.video().is_some(), s.audio().is_some());
    let (now, keys, mut shut) = (shared.now(s), s.keys.clone(), s.thirsty);
    let Some(f) = s.feed(id) else { return };
    for p in parts {
        match p {
            Part::Start { tracks, duration } => {
                (length, first) = (duration, true);
                f.tracks.clear();
                for t in tracks {
                    let (own, is_video) = (t.id, t.codec.is_video());
                    let place = if is_video { &mut f.video } else { &mut f.audio };
                    // Only the first of each kind is played.
                    if f.tracks.iter().any(|k| k.1 == is_video) {
                        continue;
                    }
                    let number = match place {
                        Some(b) => b.switch(t),
                        None => {
                            *place = Some(TrackBuffer::new(t));
                            0
                        }
                    };
                    f.tracks.push((own, is_video, number));
                }
                f.video.iter_mut().chain(&mut f.audio).for_each(TrackBuffer::new_group);
            }
            Part::Locked(kind, about) => {
                if notes.len() < 64 {
                    notes.push((kind, about));
                }
            }
            Part::Sample(mut x) => {
                let Some((_, is_video, number)) = f.tracks.iter().find(|t| t.0 == x.track).copied() else { continue };
                x.track = number;
                let start = x.pts.saturating_add(f.offset);
                if f.sequence && (std::mem::take(&mut f.fresh) || (start - f.end).abs() > 1_000_000) {
                    f.offset = f.end - x.pts;
                }
                x.dts = x.dts.saturating_add(f.offset);
                x.pts = x.pts.saturating_add(f.offset);
                f.end = f.end.max(x.pts + x.duration);
                if x.pts < f.window.0 && x.pts + x.duration <= f.window.0 || x.pts >= f.window.1 {
                    continue;
                }
                // It would come next, but nobody can open it.
                if x.pts <= now
                    && now < x.pts + x.duration
                    && x.lock.as_ref().is_some_and(|l| !keys.contains_key(&l.key))
                {
                    if is_video { shut.0 = true } else { shut.1 = true }
                }
                if let Some(t) = if is_video { &mut f.video } else { &mut f.audio } {
                    t.insert(x);
                }
            }
        }
    }
    let size = f.video.as_ref().and_then(|v| v.infos.last()).map(|i| i.shown);
    let has_notes = !notes.is_empty();
    let is_new = s.thirsty == (false, false) && shut != s.thirsty;
    s.thirsty = shut;
    s.notes.append(&mut notes);
    s.notes.truncate(64);
    if first && s.duration.is_none() && length.is_some() {
        s.duration = length;
        (shared.tell)(Event::Duration);
    }
    let is = (s.video().is_some(), s.audio().is_some());
    if first && was != is {
        // Another clock, and something new to decode.
        shared.change(s, |s| {
            s.by_ear = is.1;
            s.audio_turn += 1;
            s.video_turn += 1;
        });
    }
    if first && let Some(size) = size {
        if s.size == (0, 0) {
            s.size = size;
        }
        (shared.tell)(Event::Size(size.0, size.1));
    }
    if first && s.ready == 0 && s.feeds.iter().all(|f| f.video.is_some() || f.audio.is_some()) {
        s.ready = 1;
        (shared.tell)(Event::Ready(1));
        Player::work(shared);
    }
    if has_notes {
        (shared.tell)(Event::Locked);
    }
    if is_new {
        (shared.tell)(Event::NeedsKey);
    }
    shared.wake.notify_all();
}
