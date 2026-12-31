//! `<video>` and `<audio>` as scripts see them. The prelude has the rules and
//! the events; playing is up to [`crate::media`].

use super::host::{buffer, bytes_of};
use super::nodes::{arg_text, node_of, text_value};
use super::{Msg, Output, World, world};
use crate::dom::NodeId;
use crate::image::{Bitmap, ImageData};
use crate::media::draw::draw;
use crate::media::encode::Planes;
use crate::media::file::{self, Piece};
use crate::media::graph::Tap;
use crate::media::locks::Keys;
use crate::media::player::{Bar, Event, Line, Player, Refusal, Said, Snapshot, Surface};
use crate::media::{Codec, Colors, hard};
use crate::paint::Rect;
use crate::rules::What;
use crate::state::Drawing;

use fastshark_js::code::Code;
use fastshark_js::object::{Native, Res};
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use url::Url;

const NOTHING: Res = Ok(Value::Undefined);

pub struct Film {
    pub player: Player,
    surface: Arc<Surface>,
    /// Tells events of an older film of the same element apart.
    number: u64,
    /// Another site has made it.
    foreign: bool,
    /// Pictures that a script brings, one after the other.
    live: Option<Live>,
}

#[derive(Default)]
struct Live {
    size: (u32, u32),
    /// How long it has played, without the time since then.
    before: Duration,
    since: Option<Instant>,
    shown: u64,
}

impl Live {
    fn snapshot(&self) -> Snapshot {
        let time = (self.before + self.since.map_or(Duration::ZERO, |s| s.elapsed())).as_micros() as i64;
        Snapshot {
            time,
            duration: None,
            ready: 4,
            size: self.size,
            seeking: false,
            ended: false,
            shown: self.shown,
            dropped: 0,
            on_page: (self.size.0 > 0).then_some(time),
        }
    }
}

impl World {
    /// A new player for an element, instead of the one it had.
    fn new_film(&mut self, id: NodeId) {
        let number = self.id();
        let surface = Arc::new(Surface::default());
        let inbox = Mutex::new(self.inbox.clone());
        let tell = move |e| {
            let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Film(id, number, e));
        };
        let sink = self.sink.clone();
        let player = Player::new((&self.engine.mixer, self.tab), surface.clone(), tell, move || sink(Output::Film));
        player.set_visible(self.visible || self.small == Some(id));
        if let Some(t) = self.sounds.taps.get(&id) {
            player.set_tap(t.clone());
        }
        if let Some(m) = self.sounds.speakers.get(&id) {
            player.set_speaker(m);
        }
        self.drop_film(id);
        self.films.insert(id, Film { player, surface, number, foreign: false, live: None });
        self.film_controls(id);
        if self.small == Some(id) {
            self.show_small();
        }
    }

    /// Lets the window for the small film show what this film shows now.
    fn show_small(&self) {
        let film = self.small.and_then(|id| self.films.get(&id));
        (self.sink)(Output::Small(film.map(|f| (f.surface.clone(), f.player.snapshot().size))));
    }

    /// Its sound goes to a script from now on.
    pub(super) fn tap_film(&mut self, id: NodeId, tap: Arc<Tap>) {
        if let Some(f) = self.films.get(&id) {
            f.player.set_tap(if f.foreign { Arc::default() } else { tap.clone() });
        }
        self.sounds.taps.insert(id, tap);
    }

    pub(super) fn film_speaker(&self, id: NodeId, to: &Arc<crate::media::sound::Mixer>) {
        if let Some(f) = self.films.get(&id) {
            f.player.set_speaker(to);
        }
    }

    pub(super) fn drop_film(&mut self, id: NodeId) {
        if self.films.remove(&id).is_some() {
            Arc::make_mut(&mut self.session.state).drawings.remove(&id);
            self.touched.insert(id);
            self.state_changed();
        }
    }

    /// The film has this size on the page.
    fn film_sized(&mut self, id: NodeId, size: (u32, u32)) {
        let Some(f) = self.films.get(&id) else { return };
        let old = self.session.state.drawings.get(&id).map(|d| (d.0.width, d.0.height));
        let controls = self.doc().attr(id, "controls").is_some();
        if old == Some(size) || self.doc().tag(id) != Some("video") && !controls {
            return;
        }
        let image = ImageData::film(size.0, size.1, f.surface.clone());
        Arc::make_mut(&mut self.session.state).drawings.insert(id, Drawing(Arc::new(image)));
        self.touched.insert(id);
        self.state_changed();
    }

    /// With controls there is something to see before the first picture.
    fn film_controls(&mut self, id: NodeId) {
        let doc = self.doc();
        if doc.attr(id, "controls").is_some() && !self.session.state.drawings.contains_key(&id) {
            let size = if doc.tag(id) == Some("audio") { (300, 54) } else { (300, 150) };
            self.film_sized(id, size);
        }
    }

    /// Films nobody sees only need their sound.
    pub(super) fn films_visible(&self) {
        let is_small = |id: &NodeId| self.small == Some(*id);
        self.films.iter().for_each(|(id, f)| f.player.set_visible(self.visible || is_small(id)));
    }

    /// What a film shows now, its size, and whether it is secret.
    pub(super) fn film_picture(&self, id: NodeId) -> Option<(Arc<Bitmap>, (f64, f64), bool)> {
        let f = self.films.get(&id)?;
        let p = f.surface.picture()?;
        let (w, h) = f.live.as_ref().map_or_else(|| f.player.snapshot().size, |l| l.size);
        let mut pixels = vec![0; w as usize * h as usize];
        let all = Rect::new(0, 0, w as i32, h as i32);
        draw(&p, all, all, (&mut pixels, w as usize), 0xFF00_0000);
        let b = Bitmap { width: w, height: h, pixels, opaque: true };
        Some((Arc::new(b), (w.into(), h.into()), f.foreign))
    }

    fn load_film(&mut self, id: NodeId, url: Url) {
        let origin = self.url.origin();
        let Some(f) = self.films.get_mut(&id) else { return };
        f.foreign = !matches!(url.scheme(), "blob" | "data") && url.origin() != origin;
        if f.foreign && self.sounds.taps.contains_key(&id) {
            // Nor may a page listen to what is not its own.
            f.player.set_tap(Default::default());
        }
        let filler = f.player.filler();
        let (engine, page, partition) = (self.engine.clone(), self.url.clone(), self.page.site.partition.clone());
        let own = match url.scheme() {
            _ if !self.page.rules.allows(What::Media, &url) => Some(None),
            "blob" => Some(self.file(&url).map(|(_, b)| b)),
            "data" => {
                let r = crate::net::Request {
                    url: &url,
                    kind: crate::net::Kind::Image,
                    referrer: Some(&page),
                    partition: Some(&partition),
                    post: None,
                    reload: false,
                    save: false,
                };
                Some(engine.net.get(&r).ok().map(|r| r.body))
            }
            _ => None,
        };
        let fetch: file::Fetch = match own {
            Some(b) => {
                let b: Option<bytes::Bytes> = b.map(Into::into);
                Box::new(move |_, _| Some(Piece { bytes: b.clone()?, whole: true, total: None }))
            }
            None => Box::new(move |from, length| engine.net.part(&url, &page, &partition, from, length).ok()),
        };
        let t = std::thread::Builder::new().name("film".into()).stack_size(1 << 20);
        let _ = t.spawn(move || file::load(&filler, fetch));
    }
}

/// An event of a player for the prelude: its name and what belongs to it.
pub fn happened(vm: &mut Vm, id: NodeId, number: u64, e: Event) {
    let w = world(vm);
    if w.films.get(&id).is_none_or(|f| f.number != number) {
        return;
    }
    let num = |v: u32| Value::Num(v.into());
    let (kind, args) = match e {
        Event::Ready(n) => ("ready", vec![num(n.into())]),
        Event::Size(a, b) => {
            w.film_sized(id, (a, b));
            ("size", vec![num(a), num(b)])
        }
        Event::Seeked => ("seeked", vec![]),
        Event::Ended => ("ended", vec![]),
        Event::Failed => ("failed", vec![]),
        Event::Loaded(all) => ("loaded", vec![Value::Bool(all)]),
        Event::Duration => ("duration", vec![]),
        Event::Locked => ("locked", vec![]),
        Event::NeedsKey => ("thirsty", vec![]),
    };
    vm.enter(|vm| {
        let node = super::nodes::wrap(vm, id);
        let args: Vec<Value> = [node, text_value(kind)].into_iter().chain(args).collect();
        if let Err(e) = super::hook(vm, "filmEvent", &args) {
            super::report(vm, e);
        }
    });
}

fn number(vm: &Vm, c: Call, i: usize) -> f64 {
    if let Value::Num(n) = vm.arg(c, i) { n } else { 0.0 }
}

/// Seconds of the page as time of a film.
fn micros(s: f64) -> i64 {
    if s.is_nan() { 0 } else { (s * 1e6).round().clamp(-1e17, 1e17) as i64 }
}

fn seconds(t: i64) -> Value {
    Value::Num(t as f64 / 1e6)
}

fn film<T>(vm: &mut Vm, c: Call, f: impl FnOnce(&Player) -> T) -> Option<T> {
    let id = node_of(vm, &vm.arg(c, 0))?;
    world(vm).films.get(&id).map(|x| f(&x.player))
}

/// `(element, planes, width, height)`: the next picture of a stream, or none if
/// it only has sound.
fn live(vm: &mut Vm, c: Call) -> Res {
    let Some(id) = node_of(vm, &vm.arg(c, 0)) else { return NOTHING };
    let picture = bytes_of(vm, &vm.arg(c, 1)).and_then(|data| {
        let side = |i| if let Value::Num(n) = vm.arg(c, i) { n as usize } else { 0 };
        let mut p = Planes { width: side(2), height: side(3), data }.picture()?;
        // Of a call, where the other side says what its numbers mean.
        if let Value::Num(matrix) = vm.arg(c, 4) {
            let known = |v: usize| (v != 2).then_some(v as u8);
            let full = vm.arg(c, 6).truthy();
            p.colors = Colors { matrix: known(matrix as usize), transfer: known(side(5)), full };
        }
        Some(p)
    });
    let w = world(vm);
    let Some(f) = w.films.get_mut(&id) else { return NOTHING };
    let mut events = Vec::new();
    if f.live.is_none() {
        events.push(Event::Ready(4));
    }
    let l = f.live.get_or_insert_default();
    if let Some(p) = picture {
        let size = (p.width as u32, p.height as u32);
        if l.size != size {
            l.size = size;
            events.insert(0, Event::Size(size.0, size.1));
        }
        l.shown += 1;
        f.surface.show(p);
        (w.sink)(Output::Film);
    }
    let number = f.number;
    for e in events {
        let _ = w.inbox.send(Msg::Film(id, number, e));
    }
    NOTHING
}

fn new(vm: &mut Vm, c: Call) -> Res {
    if let Some(id) = node_of(vm, &vm.arg(c, 0)) {
        world(vm).new_film(id);
    }
    NOTHING
}

fn end(vm: &mut Vm, c: Call) -> Res {
    if let Some(id) = node_of(vm, &vm.arg(c, 0)) {
        world(vm).drop_film(id);
    }
    NOTHING
}

/// `(element, address)`
fn open(vm: &mut Vm, c: Call) -> Res {
    let address = arg_text(vm, c, 1)?;
    if let (Some(id), Ok(url)) = (node_of(vm, &vm.arg(c, 0)), Url::parse(&address)) {
        world(vm).load_film(id, url);
    }
    NOTHING
}

/// `(element, what, number)`
fn control(vm: &mut Vm, c: Call) -> Res {
    let (what, v) = (arg_text(vm, c, 1)?, number(vm, c, 2));
    let id = node_of(vm, &vm.arg(c, 0));
    if let Some(l) = id.and_then(|id| world(vm).films.get_mut(&id)?.live.as_mut()) {
        match what.as_str() {
            "play" => l.since = l.since.or_else(|| Some(Instant::now())),
            "pause" => l.before += l.since.take().map_or(Duration::ZERO, |s| s.elapsed()),
            _ => {}
        }
        return NOTHING;
    }
    film(vm, c, |p| match what.as_str() {
        "play" => p.play(),
        "pause" => p.pause(),
        "seek" => p.seek(micros(v)),
        "speed" => p.set_speed(v),
        "volume" => p.set_volume(v as f32),
        "duration" => p.set_duration((v.is_finite() && v >= 0.0).then(|| micros(v))),
        "finish" => p.finish(v != 0.0),
        _ => {}
    });
    NOTHING
}

/// `[time, duration, readiness, width, height, seeking, ended, shown, dropped,
/// time of the picture, offset of the feed that was asked for]`
fn state(vm: &mut Vm, c: Call) -> Res {
    let feed = if let Value::Num(n) = vm.arg(c, 1) { Some(n as u64) } else { None };
    let Some((s, offset)) = film(vm, c, |p| (p.snapshot(), feed.and_then(|f| p.offset(f)))) else {
        return Ok(Value::Null);
    };
    let live = node_of(vm, &vm.arg(c, 0)).and_then(|id| world(vm).films.get(&id)?.live.as_ref().map(Live::snapshot));
    let s = live.unwrap_or(s);
    let num = |v: f64| Value::Num(v);
    let all = vec![
        seconds(s.time),
        s.duration.map_or(Value::Null, seconds),
        num(s.ready.into()),
        num(s.size.0.into()),
        num(s.size.1.into()),
        Value::Bool(s.seeking),
        Value::Bool(s.ended),
        num(s.shown as f64),
        num(s.dropped as f64),
        s.on_page.map_or(Value::Null, seconds),
        offset.map_or(Value::Null, seconds),
    ];
    Ok(Value::Obj(vm.new_array(all)))
}

/// `(element, feed)`: starts and ends of what is there, one after the other.
fn buffered(vm: &mut Vm, c: Call) -> Res {
    let feed = if let Value::Num(n) = vm.arg(c, 1) { Some(n as u64) } else { None };
    let all = film(vm, c, |p| p.buffered(feed)).unwrap_or_default();
    let all = all.into_iter().flat_map(|(a, b)| [seconds(a), seconds(b)]).collect();
    Ok(Value::Obj(vm.new_array(all)))
}

fn add_feed(vm: &mut Vm, c: Call) -> Res {
    Ok(film(vm, c, Player::add_feed).map_or(Value::Null, |n| Value::Num(n as f64)))
}

/// `(element, feed, what, …)`
fn feed(vm: &mut Vm, c: Call) -> Res {
    let (id, what) = (number(vm, c, 1) as u64, arg_text(vm, c, 2)?);
    let (a, b, d) = (number(vm, c, 3), number(vm, c, 4), number(vm, c, 5));
    film(vm, c, |p| match what.as_str() {
        "drop" => p.drop_feed(id),
        "reset" => p.reset_feed(id),
        "offset" => p.set_offset(id, micros(a), (micros(b), micros(d))),
        "remove" => p.remove(id, micros(a), micros(b)),
        "sequence" => p.set_sequence(id, a != 0.0),
        _ => {}
    });
    NOTHING
}

/// `(element, feed, number of bytes)`: whether there is no room for them.
fn feed_full(vm: &mut Vm, c: Call) -> Res {
    let (id, n) = (number(vm, c, 1) as u64, number(vm, c, 2) as usize);
    Ok(Value::Bool(film(vm, c, |p| p.is_full(id, n)).unwrap_or(false)))
}

/// `(element, feed)`: whether the description of the film has arrived.
fn feed_started(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 1) as u64;
    Ok(Value::Bool(film(vm, c, |p| p.has_started(id)).unwrap_or(false)))
}

/// `(element, feed, bytes)`: 0, 1 if they are broken, 2 if there is no room.
fn append(vm: &mut Vm, c: Call) -> Res {
    let bytes = bytes_of(vm, &vm.arg(c, 2)).unwrap_or_default();
    let id = number(vm, c, 1) as u64;
    let r = film(vm, c, |p| p.append(id, &bytes)).unwrap_or(Err(Refusal::Broken));
    Ok(Value::Num(match r {
        Ok(()) => 0.0,
        Err(Refusal::Broken) => 1.0,
        Err(Refusal::Full) => 2.0,
    }))
}

/// The kinds of files, by what can be in them.
#[derive(Clone, Copy, PartialEq)]
enum Container {
    Mp4,
    Webm,
    Ogg,
    Mp3,
    Wave,
    /// These always have the same in them.
    Aac,
    Flac,
}

impl Container {
    fn of(kind: &str) -> Option<Container> {
        Some(match kind {
            "video/mp4" | "audio/mp4" | "audio/x-m4a" | "video/x-m4v" | "audio/m4a" => Container::Mp4,
            "video/webm" | "audio/webm" => Container::Webm,
            "audio/ogg" | "video/ogg" | "application/ogg" => Container::Ogg,
            "audio/mpeg" | "audio/mp3" | "audio/x-mp3" => Container::Mp3,
            "audio/wav" | "audio/x-wav" => Container::Wave,
            "audio/aac" => Container::Aac,
            "audio/flac" => Container::Flac,
            _ => return None,
        })
    }

    /// Whether a codec, as in `codecs="…"`, can be played.
    fn plays(self, codec: &str) -> bool {
        let mut parts = codec.trim().split('.');
        match (parts.next().unwrap_or_default(), self) {
            ("avc1" | "avc3", Container::Mp4) => {
                // Profiles with eight bits and shared colours.
                let profile = parts.next().and_then(|p| u8::from_str_radix(p.get(..2)?, 16).ok());
                profile.is_none_or(|p| matches!(p, 66 | 77 | 88 | 100))
            }
            // Main and Main 10, and those that know no more.
            ("hvc1" | "hev1", Container::Mp4) => {
                parts.next().is_none_or(|p| matches!(p.trim_start_matches(['A', 'B', 'C']), "1" | "2" | "3"))
            }
            ("vp8" | "vp08", Container::Webm) => true,
            ("vp9", Container::Mp4 | Container::Webm) => parts.next().is_none(),
            ("vp09", Container::Mp4 | Container::Webm) => {
                parts.next().is_none_or(|p| matches!(p, "00" | "01" | "02" | "03"))
            }
            ("av01", Container::Mp4 | Container::Webm) => {
                let rest: Vec<&str> = parts.take(3).collect();
                matches!(rest.as_slice(), ["0" | "1" | "2", level, "08" | "10" | "12"] if level.len() == 3)
            }
            ("mp4a", Container::Mp4) => {
                let rest: Vec<&str> = parts.collect();
                matches!(
                    rest.as_slice(),
                    ["40"] | ["40", "2" | "02" | "5" | "05" | "29"] | ["66" | "67" | "68" | "69" | "6B"]
                )
            }
            ("opus" | "Opus", Container::Mp4 | Container::Webm | Container::Ogg)
            | ("vorbis", Container::Webm | Container::Ogg)
            | ("flac" | "fLaC", Container::Mp4 | Container::Ogg)
            | ("mp3", Container::Mp4 | Container::Mp3)
            | ("1", Container::Wave) => true,
            _ => false,
        }
    }
}

/// Pixels per second that one thread can decode with room to spare.
const MAX_PIXELS: f64 = 1920.0 * 1080.0 * 62.0;

/// How sure it is that this type can be played: an empty text, `maybe` or
/// `probably`.
/// What the graphics card can take apart, if it knows the codec.
const MOST_PIXELS: f64 = 4096.0 * 2304.0 * 60.0;
/// In one picture, with some room for how codecs round.
const USUAL_PIXELS: f64 = 1920.0 * 1088.0;

/// The kind of pictures that a type speaks of.
fn hard_codec(mime: &str) -> Option<Codec> {
    let is = |names: &[&str]| names.iter().any(|n| mime.contains(n));
    match () {
        () if is(&["avc1", "avc3"]) => Some(Codec::H264),
        () if is(&["hvc1", "hev1"]) => Some(Codec::H265),
        () if is(&["vp08", "vp8"]) => Some(Codec::Vp8),
        () if is(&["vp09", "vp9"]) => Some(Codec::Vp9),
        () if is(&["av01"]) => Some(Codec::Av1),
        () => None,
    }
}

/// `(type, pixels)`: whether the machine has a part that takes such films
/// apart.
fn is_hard(vm: &mut Vm, c: Call) -> Res {
    let is_large = number(vm, c, 1) > USUAL_PIXELS;
    Ok(Value::Bool(hard_codec(&arg_text(vm, c, 0)?).is_some_and(|c| hard::can_decode(c, is_large))))
}

pub fn can_play(mime: &str) -> &'static str {
    let mut parts = mime.split(';');
    let kind = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let Some(kind) = Container::of(&kind) else { return "" };
    // Pictures that are larger or come faster than they can be decoded.
    let limit = |name: &str, usual: f64| {
        let found =
            mime.split(';').filter_map(|p| p.split_once('=')).find(|(n, _)| n.trim().eq_ignore_ascii_case(name));
        found.and_then(|(_, v)| v.trim().trim_matches('"').parse::<f64>().ok()).unwrap_or(usual)
    };
    let (width, height, rate) = (limit("width", 0.0), limit("height", 0.0), limit("framerate", 30.0));
    let many = width * height * rate;
    if many > MOST_PIXELS || width > 4096.0 || height > 4096.0 || rate > 120.0 {
        return "";
    }
    let is_large = width * height > USUAL_PIXELS;
    if many > MAX_PIXELS && !hard_codec(mime).is_some_and(|c| hard::can_decode(c, is_large)) {
        return "";
    }
    let eotf = mime.split(';').filter_map(|p| p.split_once('=')).find(|(n, _)| n.trim().eq_ignore_ascii_case("eotf"));
    if eotf.is_some_and(|(_, v)| !v.trim().trim_matches('"').eq_ignore_ascii_case("bt709")) {
        return "";
    }
    let param = |p: &str| {
        let (name, value) = p.split_once('=')?;
        name.trim().eq_ignore_ascii_case("codecs").then(|| value.trim().trim_matches('"').to_string())
    };
    // The list of codecs may contain semicolons only inside of quotes.
    match parts.find_map(param) {
        None if matches!(kind, Container::Mp3 | Container::Aac | Container::Flac) => "probably",
        None => "maybe",
        Some(l) if !l.is_empty() && l.split(',').all(|c| kind.plays(c)) => "probably",
        Some(_) => "",
    }
}

fn can(vm: &mut Vm, c: Call) -> Res {
    Ok(text_value(can_play(&arg_text(vm, c, 0)?)))
}

/// `(element, shown, paused, time, duration, loaded, volume, full)`, or only
/// the element without controls.
fn film_bar(vm: &mut Vm, c: Call) -> Res {
    let on = |vm: &Vm, i| vm.arg(c, i).truthy();
    let bar = matches!(vm.arg(c, 1), Value::Bool(_)).then(|| Bar {
        shown: on(vm, 1),
        paused: on(vm, 2),
        time: number(vm, c, 3),
        duration: number(vm, c, 4),
        loaded: number(vm, c, 5),
        volume: number(vm, c, 6),
        full: on(vm, 7),
        is_sound: false,
    });
    let Some(id) = node_of(vm, &vm.arg(c, 0)) else { return NOTHING };
    let w = world(vm);
    let is_sound = w.doc().tag(id) == Some("audio");
    let Some(f) = w.films.get(&id) else { return NOTHING };
    let new = bar.map(|b| Bar { is_sound, ..b });
    let old = std::mem::replace(&mut *f.surface.bar.lock().unwrap_or_else(PoisonError::into_inner), new);
    if old != new {
        w.film_controls(id);
        (w.sink)(Output::Film);
    }
    NOTHING
}

/// `(element, [text, line, position, size, align, …])`: what is said now. A
/// line is a percentage, or 1000 more than its number.
fn film_text(vm: &mut Vm, c: Call) -> Res {
    let all = vm.array_items(&vm.arg(c, 1));
    let num = |v: &Value| if let Value::Num(n) = v { *n } else { f64::NAN };
    let one = |[text, line, position, size, align]: &[Value; 5]| Said {
        text: vm.display(text),
        line: match num(line) {
            n if n.is_nan() => None,
            n if (0.0..=100.0).contains(&n) => Some(Line::Percent(n as f32)),
            n => Some(Line::Number((n - 1000.0).clamp(-99.0, 99.0) as i32)),
        },
        position: num(position) as f32,
        size: num(size) as f32,
        align: num(align) as f32,
    };
    let said: Vec<Said> = all.as_chunks::<5>().0.iter().map(one).collect();
    let Some(id) = node_of(vm, &vm.arg(c, 0)) else { return NOTHING };
    let w = world(vm);
    if let Some(f) = w.films.get(&id) {
        *f.surface.said.lock().unwrap_or_else(PoisonError::into_inner) = said;
        (w.sink)(Output::Film);
    }
    NOTHING
}

/// Asks for the whole screen, or gives it back.
fn go_full(vm: &mut Vm, c: Call) -> Res {
    let on = vm.arg(c, 0).truthy();
    if !super::frames::wants_screen(vm, on)? {
        (world(vm).sink)(Output::Fullscreen(on));
    }
    NOTHING
}

/// An element covers the page now, or none does.
fn is_full(vm: &mut Vm, c: Call) -> Res {
    world(vm).full = vm.arg(c, 0).truthy();
    NOTHING
}

/// This film is shown in a small window of its own, or none is.
fn small(vm: &mut Vm, c: Call) -> Res {
    let id = node_of(vm, &vm.arg(c, 0));
    let w = world(vm);
    w.small = id;
    w.films_visible();
    w.show_small();
    NOTHING
}

fn small_paused(vm: &mut Vm, c: Call) -> Res {
    let on = vm.arg(c, 0).truthy();
    (world(vm).sink)(Output::SmallPaused(on));
    NOTHING
}

fn awake(vm: &mut Vm, c: Call) -> Res {
    let on = vm.arg(c, 0).truthy();
    (world(vm).sink)(Output::Awake(on));
    NOTHING
}

/// Whether the user has just clicked or pressed a key.
fn acting(vm: &mut Vm, _: Call) -> Res {
    Ok(Value::Bool(world(vm).acted.is_some_and(|t| t.elapsed() < Duration::from_secs(5))))
}

/// How many milliseconds ago the user did something, and where.
fn last_act(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let Some(t) = w.acted else { return NOTHING };
    let mut all = vec![Value::Num(t.elapsed().as_secs_f64() * 1000.0)];
    all.extend(w.acted_at.iter().flat_map(|(x, y)| [Value::Num(f64::from(*x)), Value::Num(f64::from(*y))]));
    Ok(Value::Obj(vm.new_array(all)))
}

/// Whether the user has just pressed something.
fn active_now(vm: &mut Vm, _: Call) -> Res {
    Ok(Value::Bool(is_active_now(world(vm))))
}

/// Whether the user has just done something here.
pub fn is_active_now(w: &World) -> bool {
    w.acted.is_some_and(|t| t.elapsed().as_secs() < 5)
}

fn active(vm: &mut Vm, _: Call) -> Res {
    Ok(Value::Bool(world(vm).active))
}

fn keys_kit(vm: &mut Vm, _: Call) -> Res {
    static CODE: OnceLock<Option<Arc<Code>>> = OnceLock::new();
    super::host::kit(vm, "keys", include_str!("keys.js"), &CODE)
}

/// `(element, [name, key, …])`: opens what is locked with them.
fn film_keys(vm: &mut Vm, c: Call) -> Res {
    let list = vm.arg(c, 1);
    let all: Vec<Vec<u8>> = vm.array_items(&list).iter().filter_map(|v| bytes_of(vm, v)).collect();
    let pairs = all.as_chunks::<2>().0.iter();
    let keys: Keys = pairs.filter_map(|[name, key]| Some((name.clone(), key[..].try_into().ok()?))).collect();
    film(vm, c, |p| p.set_keys(Arc::new(keys)));
    NOTHING
}

/// `(element)`: what the film says about its keys, each with its kind.
fn film_notes(vm: &mut Vm, c: Call) -> Res {
    let notes = film(vm, c, Player::take_notes).unwrap_or_default();
    let foreign = node_of(vm, &vm.arg(c, 0)).and_then(|id| world(vm).films.get(&id)).is_some_and(|f| f.foreign);
    let mut all = Vec::new();
    for (kind, about) in notes {
        // Films of others say nothing about themselves.
        let (kind, about) = if foreign { ("", Value::Null) } else { (kind, buffer(vm, about.to_vec())) };
        all.push(Value::Obj(vm.new_array(vec![text_value(kind), about])));
    }
    Ok(Value::Obj(vm.new_array(all)))
}

pub const NATIVES: &[(&str, u32, Native)] = &[
    ("keysKit", 0, keys_kit),
    ("filmKeys", 2, film_keys),
    ("filmNotes", 1, film_notes),
    ("newFilm", 1, new),
    ("filmLive", 7, live),
    ("endFilm", 1, end),
    ("openFilm", 2, open),
    ("film", 3, control),
    ("filmState", 1, state),
    ("filmBuffered", 2, buffered),
    ("addFeed", 1, add_feed),
    ("feed", 6, feed),
    ("append", 3, append),
    ("feedFull", 3, feed_full),
    ("feedStarted", 2, feed_started),
    ("canPlay", 1, can),
    ("isHard", 2, is_hard),
    ("active", 0, active),
    ("activeNow", 0, active_now),
    ("acting", 0, acting),
    ("lastAct", 0, last_act),
    ("filmBar", 8, film_bar),
    ("filmText", 2, film_text),
    ("small", 1, small),
    ("smallPaused", 1, small_paused),
    ("goFull", 1, go_full),
    ("isFull", 1, is_full),
    ("awake", 1, awake),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types() {
        for (t, want) in [
            ("video/mp4", "maybe"),
            ("video/mp4; codecs=\"avc1.640028, mp4a.40.2\"", "probably"),
            ("video/mp4; codecs=\"av01.0.08M.08\"", "probably"),
            ("video/mp4; codecs=\"av01\"", ""),
            ("video/webm; codecs=\"vp09.02.51.10.01.09.16.09.00\"", "probably"),
            ("video/webm; codecs=\"avc1.640028\"", ""),
            ("audio/mpeg", "probably"),
            ("audio/mpeg; codecs=\"mp4a.40.2\"", ""),
            ("audio/ogg", "maybe"),
            ("audio/ogg; codecs=\"vorbis\"", "probably"),
            ("audio/webm; codecs=\"vorbis\"", "probably"),
            ("audio/mp4; codecs=\"fLaC\"", "probably"),
            ("audio/wav; codecs=\"1\"", "probably"),
            ("audio/wav; codecs=\"2\"", ""),
            ("audio/webm;codecs=opus", "probably"),
            ("video/webm; codecs=\"vp9\"; width=640", "probably"),
            ("video/mp4; codecs=\"avc1.6E0028\"", ""),
            ("video/ogg; codecs=\"theora\"", ""),
            ("video/webm; codecs=\"vp9\"; width=3840; height=2160; framerate=60", ""),
            ("video/webm; codecs=\"vp9\"; width=1920; height=1080; framerate=60", "probably"),
            ("video/webm; codecs=\"vp9\"; eotf=smpte2084", ""),
            ("", ""),
        ] {
            assert_eq!(can_play(t), want, "{t}");
        }
    }
}
