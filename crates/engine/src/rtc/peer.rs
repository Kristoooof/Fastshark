//! One end of a call, in a thread of its own.

use super::picture::{Aims, Coded, Made, Maker, Seen, Viewer};
use super::sound::{Ear, Mouth};
use super::stun::{self, Draft, Message, kind, new_id};
use super::turn::{Came, Relay};
use super::ways::{self, Act, News, Ways};
use crate::fast::HashMap;
use crate::media::codec::Picture;
use crate::media::graph::{Cable, Tap};
use crate::media::{Codec, Colors};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use str0m::bwe::{Bitrate, BweKind};
use str0m::change::SdpOffer;
use str0m::channel::{ChannelConfig, ChannelId, Reliability};
use str0m::config::{CryptoProvider, DtlsCert};
use str0m::media::{KeyframeRequestKind, MediaTime, Mid, Pt, Rid, TelephoneEvent};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{Extension, VideoColorSpace};
use str0m::{Candidate, Event, IceConnectionState, IceCreds, Input, Output, Rtc};

/// Channels of one call, and bytes that wait in them.
const MAX_CHANNELS: usize = 1024;
const MAX_CANDIDATES: usize = 300;
/// How long a server may take to tell our address.
const GATHERING: Duration = Duration::from_secs(8);
/// Without an answer for so long the other side is gone.
const GONE: Duration = Duration::from_secs(20);

fn provider() -> &'static Arc<CryptoProvider> {
    static ONE: std::sync::OnceLock<Arc<CryptoProvider>> = std::sync::OnceLock::new();
    ONE.get_or_init(|| Arc::new(str0m::crypto::from_feature_flags()))
}

/// Letters that nobody can guess.
pub fn secret(count: usize) -> String {
    const ALL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b = vec![0; count];
    let _ = getrandom::fill(&mut b);
    b.iter().map(|b| ALL[usize::from(b & 63)] as char).collect()
}

/// A certificate and its print. It lives as long as the page wants.
#[derive(Clone)]
pub struct Paper {
    pub print: String,
    inner: DtlsCert,
}

impl Paper {
    pub fn new() -> Option<Paper> {
        let inner = provider().dtls_provider.generate_certificate()?;
        let sum = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &inner.certificate);
        let all: Vec<String> = sum.as_ref().iter().map(|b| format!("{b:02X}")).collect();
        Some(Paper { print: all.join(":"), inner })
    }
}

/// A server that helps, as the page names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Helper {
    pub turn: bool,
    /// Over a line instead of packets, and whether that is a safe one.
    pub line: Option<bool>,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    /// The address as the page wrote it.
    pub url: String,
}

/// A stream that we send, by its section in the description.
#[derive(Clone, Debug)]
pub struct Stream {
    pub section: String,
    pub number: u32,
    /// For packets that are sent again.
    pub again: Option<u32>,
    /// The name of a size, if several are sent at once. Then the section is
    /// called `section~name` wherever it is about only one of them.
    pub size: Option<String>,
}

pub struct NewChannel {
    pub number: u64,
    pub label: String,
    pub protocol: String,
    pub ordered: bool,
    pub lifetime: Option<u16>,
    pub tries: Option<u16>,
    /// Both sides have agreed on this one in another way.
    pub agreed: Option<u16>,
}

pub enum Order {
    Way(News),
    /// Finds out where we can be reached. `true`: only by way of a server.
    Gather(Vec<Helper>, bool),
    /// What both have agreed on, written as if the other side had offered it.
    Agree {
        text: String,
        /// Whether we are the one that decides about the way.
        leads: bool,
        streams: Vec<Stream>,
        creds: (String, String),
    },
    /// Where the other side can be reached.
    Candidate(String),
    Channel(NewChannel),
    Say(u64, bool, Vec<u8>),
    Hang(u64),
    /// Sends sound: for which section, as which kind of packet, with how many
    /// channels. Nothing any more without a source.
    Speak(String, u8, usize, Option<(Arc<Tap>, Arc<AtomicBool>)>),
    /// Sound of a section goes there.
    Hear(String, Arc<Cable>),
    /// Sends pictures in this form, and tells how to get them in.
    Show(String, u8, Option<Codec>),
    Made(String, u8, Option<Made>),
    /// The page wants pictures of this section again from the beginning.
    Lost(String),
    Limit(String, Option<u32>, u32),
    /// A script sees the frames of a section on their way, or no longer. `true`:
    /// those that we send.
    Turn(String, bool, bool),
    /// It is done with the one with this number.
    Turned(u64, Vec<u8>),
    /// The other side shall get a whole picture.
    Whole(String),
    /// A key of a telephone, and how long it is held, in milliseconds.
    Tone(String, u8, char, u32),
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Checking,
    Connected,
    Completed,
    Disconnected,
    Failed,
}

/// For the page.
pub enum Happened {
    /// A line for descriptions, and which server has told it.
    Candidate(String, String),
    CandidateFailed {
        url: String,
        code: u16,
    },
    Gathered,
    Link(Link),
    /// The encryption stands.
    Safe,
    Closed,
    /// The other side has made a channel.
    Offered {
        number: u64,
        id: u16,
        config: NewChannel,
    },
    Open(u64, u16),
    Said(u64, bool, Vec<u8>),
    /// So many bytes still wait.
    Waiting(u64, usize),
    Hung(u64),
    /// The first sound or picture of a section has come.
    Began(String),
    Picture(String, Box<Picture>),
    /// Goes on with [`Order::Turned`].
    Moving(Box<Moving>),
}

/// A frame that a script may change.
pub struct Moving {
    pub section: String,
    pub ours: bool,
    pub number: u64,
    pub key: bool,
    pub pt: u8,
    pub time: u32,
    pub sequence: u64,
    pub size: (usize, usize),
    pub data: Vec<u8>,
}

/// What else is known about such a frame.
enum Kept {
    Said(u8, u64),
    Made(u8, Made),
    Heard(u64, Instant),
    Seen(Codec, Coded),
}

/// So many may be on their way through a script.
const MOST_KEPT: usize = 500;

pub type Tell = Arc<dyn Fn(Happened) + Send + Sync>;

/// Numbers about a call, for `getStats`.
#[derive(Clone, Debug, Default)]
pub struct Numbers {
    pub sent: u64,
    pub received: u64,
    pub trip: Option<f64>,
    pub bits: Option<f64>,
    pub pair: Option<(String, String)>,
    /// By section: packets, bytes, lost, tries for a whole picture, jitter,
    /// loudness, pictures, width and height.
    pub parts: Vec<(String, bool, Part)>,
}

#[derive(Clone, Debug, Default)]
pub struct Part {
    pub packets: u64,
    pub bytes: u64,
    pub lost: u64,
    /// The first and the last packet, and how many of them came.
    span: Option<(u64, u64, u64)>,
    pub plis: u64,
    pub nacks: u64,
    pub jitter: f64,
    pub level: f32,
    pub pictures: u64,
    pub keys: u64,
    pub size: (usize, usize),
    pub samples: u64,
    pub concealed: u64,
}

/// The page's end of the line.
pub struct Peer {
    orders: Sender<Order>,
    pub numbers: Arc<Mutex<Numbers>>,
    /// What encoders shall reach, by section.
    pub aims: Arc<Mutex<HashMap<String, Arc<Aims>>>>,
    shots: Arc<Mutex<HashMap<String, Maker>>>,
}

impl Peer {
    pub fn new(paper: &Paper, tell: Tell) -> Option<Peer> {
        let (tx, rx) = channel();
        let numbers = Arc::new(Mutex::default());
        let shots = Arc::new(Mutex::default());
        let back = Mutex::new(tx.clone());
        let news: ways::Tell = Arc::new(move |n| {
            let _ = back.lock().unwrap_or_else(PoisonError::into_inner).send(Order::Way(n));
        });
        let mut p = Work {
            paper: paper.inner.clone(),
            tell,
            back: tx.clone(),
            ways: ways::open(news)?,
            places: Vec::new(),
            gather: None,
            relays: Vec::new(),
            lines: 0,
            asked: HashMap::default(),
            finding: HashMap::default(),
            own: Vec::new(),
            theirs: Vec::new(),
            rtc: None,
            link: None,
            alone: None,
            channels: Vec::new(),
            next: 1 << 32,
            mouths: Vec::new(),
            spoken: HashMap::default(),
            ears: HashMap::default(),
            cables: HashMap::default(),
            viewers: HashMap::default(),
            began: Vec::new(),
            numbers: numbers.clone(),
            counts: HashMap::default(),
            shots: Arc::clone(&shots),
            limits: HashMap::default(),
            estimate: 1_000_000,
            start: Instant::now(),
            turned: Vec::new(),
            kept: BTreeMap::new(),
        };
        let run = move || {
            let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.run(&rx)));
            // Whatever went wrong in there, the page only sees that it is over.
            if end.is_err() {
                (p.tell)(Happened::Link(Link::Failed));
            }
        };
        std::thread::Builder::new().name("call".into()).stack_size(1 << 20).spawn(run).ok()?;
        Some(Peer { orders: tx, numbers, aims: Arc::default(), shots })
    }

    pub fn order(&self, o: Order) {
        let _ = self.orders.send(o);
    }

    /// Whether a picture for this section has any use now.
    pub fn is_wanted(&self, section: &str) -> bool {
        let all = self.shots.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(section).is_some_and(|m| !Maker::is_busy(&m.about))
    }

    pub fn show(&self, section: &str, planes: crate::media::encode::Planes) {
        let all = self.shots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(m) = all.get(section) {
            m.put(super::picture::Shot { planes, at: Instant::now() });
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.order(Order::End);
    }
}

struct Gather {
    helpers: Vec<Helper>,
    only_relays: bool,
    until: Instant,
    /// Servers whose address is not known yet.
    open: usize,
    done: bool,
}

/// A question about our own address.
struct Question {
    way: u8,
    to: SocketAddr,
    url: String,
    data: Vec<u8>,
    again: Instant,
    tries: u32,
}

struct Pipe {
    number: u64,
    id: ChannelId,
    open: bool,
    /// What the line does not take yet, and how much of it the page knows of.
    rest: std::collections::VecDeque<(bool, Vec<u8>)>,
    told: usize,
    closing: bool,
}

struct Work {
    paper: DtlsCert,
    tell: Tell,
    back: Sender<Order>,
    ways: Box<dyn Ways>,
    places: Vec<SocketAddr>,
    gather: Option<Gather>,
    relays: Vec<(Relay, String)>,
    /// Lines opened so far.
    lines: u8,
    asked: HashMap<stun::Id, Question>,
    /// Names that somebody looks for, and what for.
    finding: HashMap<String, Vec<Wanted>>,
    /// With their lines in descriptions, and who has told them.
    own: Vec<(Candidate, String, String)>,
    theirs: Vec<Candidate>,
    rtc: Option<Box<Rtc>>,
    link: Option<Link>,
    /// Since when nobody answers.
    alone: Option<Instant>,
    channels: Vec<Pipe>,
    next: u64,
    mouths: Vec<(String, u8, Mouth)>,
    /// Where the numbers of the frames go on.
    spoken: HashMap<String, u64>,
    ears: HashMap<String, Ear>,
    cables: HashMap<String, Arc<Cable>>,
    viewers: HashMap<String, (Codec, Viewer)>,
    began: Vec<String>,
    numbers: Arc<Mutex<Numbers>>,
    counts: HashMap<(String, bool), Part>,
    shots: Arc<Mutex<HashMap<String, Maker>>>,
    /// What the page or the other side allows at most.
    limits: HashMap<String, u32>,
    estimate: u32,
    start: Instant,
    /// Sections whose frames a script sees, and the frames that are there.
    turned: Vec<(String, bool)>,
    kept: BTreeMap<u64, (String, Kept)>,
}

enum Wanted {
    Helper(usize),
    Candidate(String),
}

const TICK: Duration = Duration::from_millis(20);

impl Work {
    fn say(&self, h: Happened) {
        (self.tell)(h);
    }

    fn run(&mut self, orders: &Receiver<Order>) {
        loop {
            let now = Instant::now();
            let next = self.work(now);
            let wait = next.saturating_duration_since(Instant::now()).clamp(Duration::from_millis(1), TICK * 50);
            match orders.recv_timeout(wait) {
                Ok(Order::End) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(o) => {
                    self.act(o);
                    // Whatever has piled up goes together.
                    for o in orders.try_iter().take(200) {
                        if let Order::End = o {
                            self.leave();
                            return;
                        }
                        self.act(o);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        self.leave();
    }

    fn leave(&mut self) {
        if let Some(rtc) = &mut self.rtc {
            let _ = rtc.close();
        }
        self.drain();
        for (r, _) in &mut self.relays {
            r.close();
        }
        self.flush_relays();
    }

    /// Does everything that is due, and says when there is more.
    fn work(&mut self, now: Instant) -> Instant {
        self.ask_again(now);
        if self.rtc.as_mut().is_some_and(|r| r.handle_input(Input::Timeout(now)).is_err()) {
            self.fail();
        }
        self.sounds(now);
        self.pour();
        let mut next = self.drain().unwrap_or(now + TICK * 50);
        if !self.mouths.is_empty() {
            next = next.min(now + TICK / 2);
        }
        let ears = self.ears.values().filter_map(Ear::due);
        let relays = self.relays.iter().filter_map(|r| r.0.next());
        let asked = self.asked.values().map(|q| q.again);
        let gather = self.gather.iter().filter(|g| !g.done).map(|g| g.until);
        next = ears.chain(relays).chain(asked).chain(gather).fold(next, Instant::min);
        if let Some(since) = self.alone {
            if now.duration_since(since) > GONE && self.link != Some(Link::Failed) {
                self.set_link(Link::Failed);
            }
            next = next.min(since + GONE);
            if self.link == Some(Link::Failed) {
                next = next.max(now + TICK * 25);
            }
        }
        next
    }

    fn fail(&mut self) {
        self.rtc = None;
        self.set_link(Link::Failed);
    }

    fn set_link(&mut self, l: Link) {
        if self.link != Some(l) {
            self.link = Some(l);
            self.say(Happened::Link(l));
        }
    }

    fn act(&mut self, o: Order) {
        let now = Instant::now();
        match o {
            Order::Way(n) => self.news(n, now),
            Order::Gather(helpers, only_relays) => {
                if self.gather.is_none() {
                    self.ways.act(Act::Open);
                }
                self.gather = Some(Gather { helpers, only_relays, until: now + GATHERING, open: 0, done: false });
                if !self.places.is_empty() {
                    self.collect(now);
                }
            }
            Order::Agree { text, leads, streams, creds } => {
                if self.agree(&text, leads, &streams, creds, now).is_none() {
                    self.fail();
                }
            }
            Order::Candidate(line) => self.candidate(&line),
            Order::Channel(c) => self.new_channel(c),
            Order::Say(number, binary, data) => {
                // `sctp-proto` 0.10 loses empty messages, and everything in order
                // behind them would wait for ever.
                let pipe = self.channels.iter_mut().find(|p| p.number == number);
                if let Some(p) = pipe.filter(|_| !data.is_empty()) {
                    p.told += data.len();
                    p.rest.push_back((binary, data));
                }
            }
            Order::Hang(number) => {
                if let Some(p) = self.channels.iter_mut().find(|p| p.number == number) {
                    p.closing = true;
                }
            }
            Order::Speak(section, pt, channels, source) => {
                for (_, _, old) in self.mouths.extract_if(.., |m| m.0 == section) {
                    self.spoken.insert(section.clone(), old.at());
                }
                if let Some((tap, on)) = source {
                    let at = self.spoken.get(&section).copied().unwrap_or(u64::from(rand_start()));
                    let bits = if channels == 2 { 96_000.0 } else { 40_000.0 };
                    if let Some(m) = Mouth::new(tap, on, channels, bits, at, now) {
                        self.mouths.push((section, pt, m));
                    }
                }
            }
            Order::Hear(section, cable) => {
                if let Some(e) = Ear::new(cable.clone()) {
                    self.ears.insert(section.clone(), e);
                }
                self.cables.insert(section, cable);
            }
            Order::Show(section, pt, codec) => {
                let made = codec.and_then(|c| {
                    let (back, name) = (self.back.clone(), section.clone());
                    Maker::new(c, self.estimate, move |m| back.send(Order::Made(name.clone(), pt, m)).is_ok())
                });
                let mut all = self.shots.lock().unwrap_or_else(PoisonError::into_inner);
                match made {
                    Some(m) => {
                        // The first ones know how large they are once the share is made.
                        let is_one = section.contains('~');
                        m.about.fixed.store(is_one, Ordering::Relaxed);
                        m.about.rests.store(is_one, Ordering::Relaxed);
                        all.insert(section, m);
                    }
                    None => drop(all.remove(&section)),
                }
                drop(all);
                self.share();
            }
            Order::Made(section, pt, made) => self.made(&section, pt, made),
            Order::Lost(section) => self.ask_whole(&section),
            Order::Limit(section, bits, less) => {
                match bits {
                    Some(b) => drop(self.limits.insert(section.clone(), b)),
                    None => drop(self.limits.remove(&section)),
                }
                if let Some(m) = self.shots.lock().unwrap_or_else(PoisonError::into_inner).get(&section) {
                    m.about.less.store(less, Ordering::Relaxed);
                }
                self.share();
            }
            Order::Turn(section, ours, on) => {
                self.turned.retain(|t| (&t.0, t.1) != (&section, ours));
                if on {
                    self.turned.push((section, ours));
                }
            }
            Order::Turned(number, data) => {
                let Some((section, k)) = self.kept.remove(&number) else { return };
                match k {
                    Kept::Said(pt, at) => self.speak(&section, pt, at, data, now),
                    Kept::Made(pt, m) => self.show(&section, pt, Made { data, ..m }),
                    Kept::Heard(at, came) => self.hear(&section, at, data.into(), came),
                    Kept::Seen(codec, c) => self.see(&section, codec, Coded { data: data.into(), ..c }),
                }
            }
            Order::Whole(section) => {
                let all = self.shots.lock().unwrap_or_else(PoisonError::into_inner);
                for (_, m) in all.iter().filter(|(s, _)| **s == section || s.split('~').next() == Some(&section)) {
                    m.about.key.store(true, Ordering::Relaxed);
                }
            }
            Order::Tone(section, pt, key, long) => self.tone(&section, pt, key, long, now),
            Order::End => {}
        }
    }

    // ---- Where we are ----

    fn news(&mut self, n: News, now: Instant) {
        match n {
            News::Open(places) => {
                self.places = places;
                self.collect(now);
            }
            News::Came(way, from, data) => self.came(way, from, &data, now),
            News::Lost(way) => {
                for (_, url) in self.relays.extract_if(.., |r| r.0.way == way).collect::<Vec<_>>() {
                    self.say(Happened::CandidateFailed { url, code: 701 });
                }
                self.is_gathered();
            }
            News::Found(name, ips) => {
                for w in self.finding.remove(&name).unwrap_or_default() {
                    match w {
                        Wanted::Helper(i) => self.helper_found(i, &ips, now),
                        Wanted::Candidate(line) => {
                            if let Some(ip) = ips.first() {
                                self.candidate(&line.replace(&name, &ip.to_string()));
                            }
                        }
                    }
                }
            }
        }
    }

    fn find(&mut self, name: &str, w: Wanted) {
        self.finding.entry(name.into()).or_default().push(w);
        if self.finding[name].len() == 1 {
            self.ways.act(Act::Find(name.into()));
        }
    }

    fn collect(&mut self, now: Instant) {
        let Some(g) = &mut self.gather else { return };
        let helpers = std::mem::take(&mut g.helpers);
        let only_relays = g.only_relays;
        g.open = helpers.len();
        g.helpers = helpers.clone();
        if self.own.is_empty() && !only_relays {
            for (i, place) in self.places.clone().into_iter().enumerate() {
                let Ok(c) = Candidate::host(place, "udp") else { continue };
                // Pages shall not know the addresses inside of a home.
                let name = secret_name();
                self.ways.act(Act::Name(i as u8, name.clone()));
                let line = c.to_sdp_string().replacen(&place.ip().to_string(), &name, 1);
                self.add_own(c, line, String::new());
            }
        } else if !self.own.is_empty() {
            // It begins again, but we are still in the same places.
            for (c, line, url) in self.own.clone() {
                if let Some(r) = &mut self.rtc {
                    r.add_local_candidate(c);
                }
                self.say(Happened::Candidate(line, url));
            }
            if let Some(g) = &mut self.gather {
                g.open = 0;
            }
            return self.is_gathered();
        }
        for (i, h) in helpers.iter().enumerate() {
            match h.host.trim_matches(['[', ']']).parse::<IpAddr>() {
                Ok(ip) => self.helper_found(i, &[ip], now),
                Err(_) => self.find(&h.host, Wanted::Helper(i)),
            }
        }
        self.is_gathered();
    }

    fn helper_found(&mut self, i: usize, ips: &[IpAddr], now: Instant) {
        let Some(g) = &mut self.gather else { return };
        g.open = g.open.saturating_sub(1);
        let Some(h) = g.helpers.get(i).cloned() else { return };
        let only_relays = g.only_relays;
        if let Some(is_safe) = h.line {
            let ip = ips.iter().find(|ip| self.places.iter().any(|p| p.is_ipv4() == ip.is_ipv4()));
            if let Some(ip) = ip.filter(|_| h.turn) {
                let (way, to) = (ways::LINES + self.lines, SocketAddr::new(*ip, h.port));
                self.lines = (self.lines + 1) % 100;
                self.ways.act(Act::Line(way, to, is_safe.then(|| h.host.trim_matches(['[', ']']).to_string())));
                self.relays.push((Relay::new(way, to, &h.user, &h.password, now), h.url.clone()));
            } else {
                self.say(Happened::CandidateFailed { url: h.url, code: 701 });
            }
            return self.is_gathered();
        }
        for (way, place) in self.places.clone().into_iter().enumerate() {
            let Some(ip) = ips.iter().find(|ip| ip.is_ipv4() == place.is_ipv4()) else { continue };
            let (way, to) = (way as u8, SocketAddr::new(*ip, h.port));
            if h.turn {
                let r = Relay::new(way, to, &h.user, &h.password, now);
                self.relays.push((r, h.url.clone()));
            } else if !only_relays {
                let id = new_id();
                let data = Draft::new(kind::BINDING, id).finish();
                self.asked.insert(id, Question { way, to, url: h.url.clone(), data, again: now, tries: 0 });
            }
        }
        if ips.is_empty() {
            self.say(Happened::CandidateFailed { url: h.url, code: 701 });
        }
        self.is_gathered();
    }

    fn ask_again(&mut self, now: Instant) {
        let mut lost = Vec::new();
        for (id, q) in self.asked.iter_mut().filter(|q| q.1.again <= now) {
            if q.tries >= 6 {
                lost.push(*id);
                continue;
            }
            q.again = now + Duration::from_millis(500 << q.tries.min(3));
            q.tries += 1;
            self.ways.act(Act::Send(q.way, q.to, q.data.clone()));
        }
        for q in lost.iter().filter_map(|id| self.asked.remove(id)).collect::<Vec<_>>() {
            self.say(Happened::CandidateFailed { url: q.url, code: 701 });
        }
        let mut failed = Vec::new();
        self.relays.retain_mut(|(r, url)| {
            let is_over = r.tick(now);
            if is_over {
                failed.push(url.clone());
            }
            !is_over
        });
        failed.into_iter().for_each(|url| self.say(Happened::CandidateFailed { url, code: 701 }));
        self.flush_relays();
        if self.gather.as_ref().is_some_and(|g| !g.done && g.until <= now) {
            self.asked.clear();
            if let Some(g) = &mut self.gather {
                g.open = 0;
                g.until = now + Duration::from_secs(3600);
                g.done = true;
            }
            self.say(Happened::Gathered);
        }
        self.is_gathered();
    }

    fn is_gathered(&mut self) {
        let waits = !self.asked.is_empty() || self.relays.iter().any(|r| r.0.place.is_none());
        if let Some(g) = &mut self.gather
            && !g.done
            && g.open == 0
            && !waits
            && !self.places.is_empty()
        {
            g.done = true;
            self.say(Happened::Gathered);
        }
    }

    fn flush_relays(&mut self) {
        for (r, _) in &mut self.relays {
            for data in r.out.drain(..) {
                self.ways.act(Act::Send(r.way, r.server, data));
            }
        }
    }

    fn add_own(&mut self, c: Candidate, line: String, url: String) {
        if self.own.iter().any(|(o, ..)| o.addr() == c.addr() && o.kind() == c.kind()) {
            return;
        }
        self.own.push((c.clone(), line.clone(), url.clone()));
        if let Some(r) = &mut self.rtc {
            r.add_local_candidate(c);
        }
        self.say(Happened::Candidate(line, url));
    }

    /// Our address as somebody outside sees it.
    fn seen_from_outside(&mut self, way: u8, outside: SocketAddr, url: String) {
        let Some(base) = self.places.get(usize::from(way)).copied() else { return };
        if outside == base {
            return;
        }
        if let Ok(c) = Candidate::server_reflexive(outside, base, "udp") {
            let line = without_place(&c.to_sdp_string());
            self.add_own(c, line, url);
        }
    }

    fn candidate(&mut self, line: &str) {
        let line = line.trim().trim_start_matches("a=");
        let mut words = line.split(' ');
        let (transport, name) = (words.nth(2), words.nth(1));
        // Only packets, no lines of TCP.
        if !transport.is_some_and(|t| t.eq_ignore_ascii_case("udp")) || self.theirs.len() >= MAX_CANDIDATES {
            return;
        }
        if let Some(name) = name.filter(|n| n.ends_with(".local")) {
            let line = line.to_string();
            return self.find(name, Wanted::Candidate(line.clone()));
        }
        let Ok(c) = Candidate::from_sdp_string(line) else { return };
        self.theirs.push(c.clone());
        if let Some(r) = &mut self.rtc {
            r.add_remote_candidate(c);
        }
    }

    // ---- What was agreed on ----

    fn agree(
        &mut self,
        text: &str,
        leads: bool,
        streams: &[Stream],
        creds: (String, String),
        now: Instant,
    ) -> Option<()> {
        let is_new = self.rtc.is_none();
        let creds = IceCreds { ufrag: creds.0, pass: creds.1 };
        if is_new {
            let mut config = Rtc::builder();
            config.codec_config().add_config(
                110.into(),
                None,
                str0m::format::Codec::Tele,
                str0m::media::Frequency::FORTY_EIGHT_KHZ,
                None,
                Default::default(),
            );
            let mut rtc = config
                .set_crypto_provider(provider().clone())
                .set_dtls_cert(self.paper.clone())
                .set_local_ice_credentials(creds.clone())
                .enable_h265(false)
                .set_extension(8, Extension::ColorSpace)
                .enable_bwe(Some(Bitrate::bps(self.estimate.into())))
                .set_stats_interval(Some(Duration::from_secs(1)))
                .set_reordering_size_audio(0)
                .set_sctp_max_buffered_amount(1 << 20)
                .build(now);
            for (c, ..) in &self.own {
                rtc.add_local_candidate(c.clone());
            }
            self.rtc = Some(Box::new(rtc));
        }
        let rtc = self.rtc.as_mut()?;
        let offer = SdpOffer::from_sdp_string(text).ok()?;
        rtc.sdp_api().accept_offer(offer).ok()?;
        let mut d = rtc.direct_api();
        if d.local_ice_credentials() != creds {
            d.set_local_ice_credentials(creds);
        }
        if is_new {
            d.set_ice_controlling(leads);
        }
        for s in streams {
            let mid = Mid::from(s.section.as_str());
            // `reset_stream_tx` of `str0m` 0.26 would keep it under its old number:
            // nobody could ask for lost packets then.
            let size = s.size.as_deref().map(Rid::from);
            if size.is_some()
                && let Some(only) = d.stream_tx_by_mid(mid, None).filter(|t| t.rid().is_none()).map(|t| t.ssrc())
            {
                d.remove_stream_tx(only);
            }
            let old = d.stream_tx_by_mid(mid, size).map(|t| t.ssrc());
            if old.is_none() && size.is_some() {
                d.declare_stream_tx(s.number.into(), s.again.map(Into::into), mid, size);
            }
            if let Some(old) = old.filter(|o| **o != s.number) {
                d.remove_stream_tx(old);
                d.declare_stream_tx(s.number.into(), s.again.map(Into::into), mid, size);
            }
        }
        if is_new {
            for c in &self.theirs {
                rtc.add_remote_candidate(c.clone());
            }
            rtc.bwe().set_bitrate(Bitrate::ZERO, Bitrate::bps(3_000_000));
        }
        self.drain();
        Some(())
    }

    fn new_channel(&mut self, c: NewChannel) {
        if self.channels.len() >= MAX_CHANNELS {
            return self.say(Happened::Hung(c.number));
        }
        let Some(rtc) = &mut self.rtc else {
            // The line comes later; the page asks again then.
            return self.say(Happened::Hung(c.number));
        };
        let reliability = match (c.lifetime, c.tries) {
            (Some(lifetime), _) => Reliability::MaxPacketLifetime { lifetime },
            (_, Some(retransmits)) => Reliability::MaxRetransmits { retransmits },
            _ => Reliability::Reliable,
        };
        let config = ChannelConfig {
            label: c.label,
            ordered: c.ordered,
            reliability,
            negotiated: c.agreed,
            protocol: c.protocol,
        };
        let id = rtc.direct_api().create_data_channel(config);
        self.channels.push(Pipe {
            number: c.number,
            id,
            open: false,
            rest: Default::default(),
            told: 0,
            closing: false,
        });
    }

    /// Messages into the channels, as far as there is room.
    fn pour(&mut self) {
        let Some(rtc) = &mut self.rtc else { return };
        let mut news = Vec::new();
        for p in &mut self.channels {
            if p.open {
                while let Some((binary, data)) = p.rest.front() {
                    let Some(mut c) = rtc.channel(p.id) else { break };
                    if !matches!(c.write(*binary, data), Ok(true)) {
                        break;
                    }
                    p.rest.pop_front();
                }
                let inside = rtc.channel(p.id).map_or(0, |mut c| c.buffered_amount());
                // What is on its way does not wait any more.
                let inside = inside.saturating_sub(64 << 10);
                let waiting = inside + p.rest.iter().map(|r| r.1.len()).sum::<usize>();
                if waiting < p.told {
                    p.told = waiting;
                    news.push(Happened::Waiting(p.number, waiting));
                }
            }
            if p.closing && (p.told == 0 || !p.open) {
                p.closing = false;
                rtc.direct_api().close_data_channel(p.id);
            }
        }
        news.into_iter().for_each(|n| self.say(n));
    }

    // ---- Packets ----

    fn came(&mut self, way: u8, from: SocketAddr, data: &[u8], now: Instant) {
        if let Some(i) = self.relays.iter().position(|(r, _)| r.server == from && r.way == way) {
            let (r, url) = &mut self.relays[i];
            let (came, url) = (r.came(data, now), url.clone());
            let place = r.place;
            self.flush_relays();
            match came {
                Came::Data(from, data) => {
                    if let Some((place, _)) = place {
                        self.receive(from, place, &data, now);
                    }
                }
                Came::Ready => {
                    let local = self.places.get(usize::from(way)).or(self.places.first()).copied();
                    if let (Some((place, outside)), Some(local)) = (place, local) {
                        if self.gather.as_ref().is_some_and(|g| !g.only_relays) {
                            self.seen_from_outside(way, outside, url.clone());
                        }
                        if let Ok(c) = Candidate::relayed(place, local, "udp") {
                            let line = without_place(&c.to_sdp_string());
                            self.add_own(c, line, url);
                        }
                    }
                    self.is_gathered();
                }
                Came::Failed(code) => {
                    self.relays.remove(i);
                    self.say(Happened::CandidateFailed { url, code });
                    self.is_gathered();
                }
                Came::Nothing => {}
            }
            return;
        }
        if !self.asked.is_empty()
            && let Some(m) = Message::parse(data)
            && self.asked.get(&m.id).is_some_and(|q| q.to == from)
        {
            if let Some(q) = self.asked.remove(&m.id) {
                if let Some(outside) = m.mapped() {
                    self.seen_from_outside(way, outside, q.url);
                }
                self.is_gathered();
            }
            return;
        }
        if let Some(place) = self.places.get(usize::from(way)).copied() {
            self.receive(from, place, data, now);
        }
    }

    fn receive(&mut self, from: SocketAddr, to: SocketAddr, data: &[u8], now: Instant) {
        let Some(rtc) = &mut self.rtc else { return };
        let Ok(r) = Receive::new(Protocol::Udp, from, to, data) else { return };
        let input = Input::Receive(now, r);
        if !rtc.accepts(&input) {
            return;
        }
        // What is wrong with a packet is the fault of who has sent it.
        let _ = rtc.handle_input(input);
        self.drain();
    }

    /// Everything that wants to go out. Returns when there is more.
    fn drain(&mut self) -> Option<Instant> {
        loop {
            let rtc = self.rtc.as_mut()?;
            if !rtc.is_alive() {
                self.rtc = None;
                self.say(Happened::Closed);
                return None;
            }
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => return Some(t),
                Ok(Output::Transmit(t)) => {
                    let data: &[u8] = &t.contents;
                    if let Some(way) = self.places.iter().position(|p| *p == t.source) {
                        self.ways.act(Act::Send(way as u8, t.destination, data.to_vec()));
                    } else if let Some((r, _)) =
                        self.relays.iter_mut().find(|r| r.0.place.is_some_and(|p| p.0 == t.source))
                    {
                        r.send(t.destination, data, Instant::now());
                        self.flush_relays();
                    }
                }
                Ok(Output::Event(e)) => self.event(e),
                Err(_) => {
                    self.fail();
                    return None;
                }
            }
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Connected => self.say(Happened::Safe),
            Event::IceConnectionStateChange(s) => {
                self.alone =
                    matches!(s, IceConnectionState::Disconnected | IceConnectionState::Checking).then(Instant::now);
                match s {
                    IceConnectionState::New => {}
                    IceConnectionState::Checking => self.set_link(Link::Checking),
                    IceConnectionState::Connected => self.set_link(Link::Connected),
                    IceConnectionState::Completed => self.set_link(Link::Completed),
                    IceConnectionState::Disconnected => self.set_link(Link::Disconnected),
                }
            }
            Event::Closed => self.say(Happened::Closed),
            Event::ChannelOpen(id, _) => self.opened(id),
            Event::ChannelData(d) => {
                if let Some(p) = self.channels.iter().find(|p| p.id == d.id) {
                    self.say(Happened::Said(p.number, d.binary, d.data));
                }
            }
            Event::ChannelClose(id) => {
                for p in self.channels.extract_if(.., |p| p.id == id).collect::<Vec<_>>() {
                    self.say(Happened::Hung(p.number));
                }
            }
            Event::MediaData(d) => self.media(d),
            Event::KeyframeRequest(r) => {
                let all = self.shots.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(m) = all.get(&named(&r.mid, r.rid)) {
                    m.about.key.store(true, Ordering::Relaxed);
                }
            }
            Event::EgressBitrateEstimate(k) => {
                let estimate = match k {
                    BweKind::Twcc { estimate, .. } => estimate,
                    BweKind::Remb { estimate, .. } => estimate,
                    _ => return,
                };
                self.estimate = estimate.as_u64().clamp(30_000, 20_000_000) as u32;
                self.share();
            }
            Event::PeerStats(s) => {
                let mut n = self.numbers.lock().unwrap_or_else(PoisonError::into_inner);
                (n.sent, n.received) = (s.peer_bytes_tx, s.peer_bytes_rx);
                n.trip = s.rtt.map(|r| r.as_secs_f64());
                n.bits = s.bwe_tx.map(|b| b.as_f64());
                n.pair = s.selected_candidate_pair.map(|p| (p.local.addr.to_string(), p.remote.addr.to_string()));
                n.parts = self.counts.iter().map(|(k, p)| (k.0.clone(), k.1, p.clone())).collect();
            }
            Event::MediaIngressStats(s) => {
                let (level, samples, concealed) = match self.ears.get(&*s.mid) {
                    Some(e) => (e.level, e.played, e.concealed),
                    None => Default::default(),
                };
                let p = self.count(&s.mid, false);
                (p.packets, p.bytes, p.plis, p.nacks) = (s.packets, s.bytes, s.plis, s.nacks);
                (p.level, p.samples, p.concealed) = (level, samples, concealed);
                p.jitter = f64::from(s.jitter);
            }
            Event::MediaEgressStats(s) => {
                let level = self.mouths.iter().find(|m| *m.0 == *s.mid).map_or(0.0, |m| m.2.level);
                let p = self.count(&named(&s.mid, s.rid), true);
                (p.packets, p.bytes, p.plis, p.nacks) = (s.packets, s.bytes, s.plis, s.nacks);
                p.lost = s.remote.map_or(0, |r| r.packets_lost);
                p.level = level;
            }
            _ => {}
        }
    }

    fn count(&mut self, section: &str, ours: bool) -> &mut Part {
        self.counts.entry((section.into(), ours)).or_default()
    }

    fn opened(&mut self, id: ChannelId) {
        let Some(rtc) = &mut self.rtc else { return };
        let stream = rtc.direct_api().sctp_stream_id_by_channel_id(id).unwrap_or(0);
        if let Some(p) = self.channels.iter_mut().find(|p| p.id == id) {
            p.open = true;
            let number = p.number;
            return self.say(Happened::Open(number, stream));
        }
        let config = rtc.channel(id).and_then(|c| c.config().cloned()).unwrap_or_default();
        if self.channels.len() >= MAX_CHANNELS {
            return rtc.direct_api().close_data_channel(id);
        }
        self.next += 1;
        let number = self.next;
        let (lifetime, tries) = match config.reliability {
            Reliability::Reliable => (None, None),
            Reliability::MaxPacketLifetime { lifetime } => (Some(lifetime), None),
            Reliability::MaxRetransmits { retransmits } => (None, Some(retransmits)),
        };
        self.channels.push(Pipe { number, id, open: true, rest: Default::default(), told: 0, closing: false });
        let config = NewChannel {
            number,
            label: config.label,
            protocol: config.protocol,
            ordered: config.ordered,
            lifetime,
            tries,
            agreed: config.negotiated,
        };
        self.say(Happened::Offered { number, id: stream, config });
    }

    // ---- Sound and pictures ----

    fn sounds(&mut self, now: Instant) {
        self.ears.values_mut().for_each(|e| e.play(now));
        let mut out = Vec::new();
        for (section, pt, m) in &mut self.mouths {
            out.extend(m.speak(now).into_iter().map(|(at, data)| (section.clone(), *pt, at, data)));
        }
        for (section, pt, at, data) in out {
            if self.rtc.as_ref().is_none_or(|r| !r.is_connected()) {
                return;
            }
            if self.is_turned(&section, true) {
                let about = (false, pt, at as u32, 0, (0, 0));
                self.keep(section, true, about, data, Kept::Said(pt, at));
            } else {
                self.speak(&section, pt, at, data, now);
            }
        }
    }

    fn speak(&mut self, section: &str, pt: u8, at: u64, data: Vec<u8>, now: Instant) {
        let Some(rtc) = self.rtc.as_mut().filter(|r| r.is_connected()) else { return };
        if let Some(w) = rtc.writer(Mid::from(section)) {
            let time = MediaTime::new(at, str0m::media::Frequency::FORTY_EIGHT_KHZ);
            let _ = w.write(Pt::from(pt), now, time, data);
        }
        self.drain();
    }

    fn is_turned(&self, section: &str, ours: bool) -> bool {
        let base = section.split('~').next().unwrap_or(section);
        self.turned.iter().any(|t| t.0 == base && t.1 == ours)
    }

    /// Lets a script have a frame. What it does not give back is lost.
    fn keep(
        &mut self,
        section: String,
        ours: bool,
        (key, pt, time, sequence, size): (bool, u8, u32, u64, (usize, usize)),
        data: Vec<u8>,
        k: Kept,
    ) {
        self.next += 1;
        let number = self.next;
        self.kept.insert(number, (section.clone(), k));
        while self.kept.len() > MOST_KEPT {
            self.kept.pop_first();
        }
        self.say(Happened::Moving(Box::new(Moving { section, ours, number, key, pt, time, sequence, size, data })));
    }

    fn made(&mut self, section: &str, pt: u8, made: Option<Made>) {
        let Some(m) = made else {
            self.shots.lock().unwrap_or_else(PoisonError::into_inner).remove(section);
            return;
        };
        let p = self.count(section, true);
        p.pictures += 1;
        p.keys += u64::from(m.key);
        p.size = m.size;
        if p.pictures == 1 {
            // Now it is known how large they are.
            self.share();
        }
        if self.rtc.as_ref().is_none_or(|r| !r.is_connected()) {
            // Nobody has seen it, so the next one must not need it.
            let all = self.shots.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(m) = all.get(section) {
                m.about.key.store(true, Ordering::Relaxed);
            }
            return;
        };
        if self.is_turned(section, true) {
            let mut m = m;
            let (time, data) = (self.time_of(&m) as u32, std::mem::take(&mut m.data));
            let about = (m.key, pt, time, 0, m.size);
            return self.keep(section.into(), true, about, data, Kept::Made(pt, m));
        }
        self.show(section, pt, m);
    }

    fn time_of(&self, m: &Made) -> u64 {
        m.at.duration_since(self.start).as_micros() as u64 * 9 / 100 + 90_000
    }

    fn show(&mut self, section: &str, pt: u8, m: Made) {
        let time = self.time_of(&m);
        let Some(rtc) = self.rtc.as_mut().filter(|r| r.is_connected()) else { return };
        let (mid, size) = section.split_once('~').map_or((section, None), |(m, s)| (m, Some(s)));
        if let Some(mut w) = rtc.writer(Mid::from(mid)) {
            if let Some(size) = size {
                w = w.rid(size.into());
            }
            if m.key {
                let ours = VideoColorSpace { primaries: 1, transfer: 13, matrix: 6, range: 1, ..Default::default() };
                w = w.color_space(ours);
            }
            let _ = w.write(Pt::from(pt), Instant::now(), MediaTime::from_90khz(time), m.data);
        }
        self.drain();
    }

    fn media(&mut self, d: str0m::media::MediaData) {
        let section = d.mid.to_string();
        let (first, last) = (**d.seq_range.start(), **d.seq_range.end());
        let p = self.count(&section, false);
        let s = p.span.get_or_insert((first, last, 0));
        *s = (s.0.min(first), s.1.max(last), s.2 + (last - first + 1));
        p.lost = (s.1 - s.0 + 1).saturating_sub(s.2);
        let codec = match d.params.spec().codec {
            str0m::format::Codec::Opus => {
                if !self.began.contains(&section) {
                    self.began.push(section.clone());
                    self.say(Happened::Began(section.clone()));
                }
                let at = d.time.numer();
                if self.is_turned(&section, false) {
                    let about = (false, *d.pt, at as u32, last, (0, 0));
                    return self.keep(section, false, about, d.data.to_vec(), Kept::Heard(at, d.network_time));
                }
                return self.hear(&section, at, d.data, d.network_time);
            }
            str0m::format::Codec::Vp8 => Codec::Vp8,
            str0m::format::Codec::Vp9 => Codec::Vp9,
            str0m::format::Codec::H264 => Codec::H264,
            str0m::format::Codec::Av1 => Codec::Av1,
            _ => return,
        };
        let is_key = d.is_keyframe();
        if !self.began.contains(&section) {
            self.began.push(section.clone());
            self.say(Happened::Began(section.clone()));
        }
        let p = self.count(&section, false);
        p.pictures += 1;
        p.keys += u64::from(is_key);
        let colors = d.ext_vals.color_space.map(|c| Colors {
            matrix: (c.matrix != 2).then_some(c.matrix),
            transfer: (c.transfer != 2).then_some(c.transfer),
            full: c.range == 2,
        });
        let mut c = Coded { key: is_key, whole: d.contiguous, colors, data: d.data };
        if self.is_turned(&section, false) {
            let data = std::mem::replace(&mut c.data, Arc::from([])).to_vec();
            let about = (is_key, *d.pt, d.time.numer() as u32, last, (0, 0));
            return self.keep(section, false, about, data, Kept::Seen(codec, c));
        }
        self.see(&section, codec, c);
    }

    fn hear(&mut self, section: &str, at: u64, data: Arc<[u8]>, came: Instant) {
        if let Some(e) = self.ears.get_mut(section) {
            e.put(at, data, came);
        }
    }

    fn see(&mut self, section: &str, codec: Codec, c: Coded) {
        let section = section.to_string();
        if self.viewers.get(&section).is_none_or(|v| v.0 != codec) {
            let (tell, back, name) = (self.tell.clone(), self.back.clone(), section.clone());
            let made = Viewer::new(codec, move |s| match s {
                Seen::Picture(p) => {
                    tell(Happened::Picture(name.clone(), p));
                    true
                }
                Seen::Lost => back.send(Order::Lost(name.clone())).is_ok(),
            });
            let Some(v) = made else { return };
            self.viewers.insert(section.clone(), (codec, v));
        }
        if let Some((_, v)) = self.viewers.get(&section) {
            v.put(c);
        }
    }

    fn ask_whole(&mut self, section: &str) {
        let Some(rtc) = &mut self.rtc else { return };
        let mid = Mid::from(section);
        if let Some(mut w) = rtc.writer(mid)
            && w.is_request_keyframe_possible(KeyframeRequestKind::Pli)
        {
            let _ = w.request_keyframe(None, KeyframeRequestKind::Pli);
        } else if let Some(s) = rtc.direct_api().stream_rx_by_mid(mid, None) {
            s.request_keyframe(KeyframeRequestKind::Pli);
        }
        self.drain();
    }

    /// Divides what the line can carry among the pictures.
    fn share(&mut self) {
        let all = self.shots.lock().unwrap_or_else(PoisonError::into_inner);
        let count = all.len().max(1) as u32;
        let voices = 50_000 * self.mouths.len() as u32;
        let each = self.estimate.saturating_sub(voices) / count;
        let limit = |section: &str| self.limits.get(section).copied().unwrap_or(4_000_000);
        let mut sizes: HashMap<&str, Vec<(&String, &Maker)>> = HashMap::default();
        for (section, m) in all.iter() {
            match section.split_once('~') {
                Some((s, _)) => sizes.entry(s).or_default().push((section, m)),
                None => m.about.bits.store(each.min(limit(section)), Ordering::Relaxed),
            }
        }
        for mut group in sizes.into_values() {
            // First the smallest one: everybody can use that.
            group.sort_by_key(|(_, m)| Reverse(m.about.less.load(Ordering::Relaxed)));
            let mut left = each * group.len() as u32;
            let whole = group.iter().map(|(_, m)| m.about.pixels.load(Ordering::Relaxed)).max().unwrap_or(0);
            for (i, (section, m)) in group.iter().enumerate() {
                let less = m.about.less.load(Ordering::Relaxed).max(100) as usize;
                let pixels = whole * 10_000 / (less * less);
                let (least, most) = bits_for(pixels);
                let most = most.min(limit(section));
                // Until the first picture has come nobody knows.
                let rests = i > 0 && (whole == 0 || left < least.min(most));
                let bits = if rests { 0 } else { left.min(most) };
                left -= bits;
                m.about.bits.store(bits.max(30_000), Ordering::Relaxed);
                if m.about.rests.swap(rests, Ordering::Relaxed) && !rests {
                    m.about.key.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    /// A key of a telephone.
    fn tone(&mut self, section: &str, pt: u8, key: char, long: u32, now: Instant) {
        let Some(event) = "0123456789*#ABCD".find(key) else { return };
        let duration = Duration::from_millis(long.clamp(40, 6000).into());
        let event = TelephoneEvent { event: event as u8, end: false, volume: 10, duration };
        let at = self.mouths.iter().find(|m| m.0 == section).map(|m| m.2.at());
        let Some(rtc) = self.rtc.as_mut().filter(|r| r.is_connected()) else { return };
        if let (Some(w), Some(at)) = (rtc.writer(Mid::from(section)), at) {
            let time = MediaTime::new(at, str0m::media::Frequency::FORTY_EIGHT_KHZ);
            let _ = w.telephone_event(event).write(Pt::from(pt), now, time, Vec::new());
        }
        self.drain();
    }
}

/// What a section is called where it is about one of several sizes.
fn named(mid: &str, size: Option<Rid>) -> String {
    size.map_or_else(|| mid.to_string(), |s| format!("{mid}~{s}"))
}

/// With how many bits a picture of this size begins to be worth something, and
/// from where on more are of no use.
fn bits_for(pixels: usize) -> (u32, u32) {
    match pixels {
        0..100_000 => (30_000, 200_000),
        100_000..400_000 => (120_000, 700_000),
        400_000..1_400_000 => (400_000, 2_500_000),
        _ => (800_000, 5_000_000),
    }
}

fn rand_start() -> u32 {
    let mut b = [0; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b) >> 1
}

fn secret_name() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = b[6] & 15 | 64;
    b[8] = b[8] & 63 | 128;
    let h: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{}-{}-{}-{}-{}.local", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]);
    debug_assert!(ways::is_secret_name(&name));
    name
}

/// Without the address of the socket inside.
fn without_place(line: &str) -> String {
    let mut out: Vec<&str> = line.split(' ').collect();
    for i in 0..out.len().saturating_sub(1) {
        match out[i] {
            "raddr" => out[i + 1] = "0.0.0.0",
            "rport" => out[i + 1] = "0",
            _ => {}
        }
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::encode::Planes;
    use crate::media::sound::Frame;

    struct End {
        peer: Peer,
        news: Receiver<Happened>,
        name: (String, String),
        print: String,
    }

    /// A line that loses one packet out of so many.
    struct Bad(Box<dyn Ways>, u32, std::cell::Cell<u32>);

    impl Ways for Bad {
        fn act(&self, a: Act) {
            // In no regular order, but always the same.
            let n = self.2.get().wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            self.2.set(n);
            if self.1 == 0 || !matches!(a, Act::Send(..)) || !(n >> 8).is_multiple_of(self.1) {
                self.0.act(a);
            }
        }
    }

    thread_local!(static LOSES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });

    fn end() -> End {
        ways::HOST.get_or_init(|| {
            Box::new(|tell| {
                let d = Box::new(ways::Direct::new(tell));
                Some(Box::new(Bad(d, LOSES.get(), 7.into())))
            })
        });
        let paper = Paper::new().expect("a certificate");
        let (tx, news) = channel();
        let tx = Mutex::new(tx);
        let tell = move |h| drop(tx.lock().unwrap_or_else(PoisonError::into_inner).send(h));
        let peer = Peer::new(&paper, Arc::new(tell)).expect("a peer");
        End { peer, news, name: (secret(4), secret(24)), print: paper.print }
    }

    /// What `other` would say about itself. `sends`: whether it has something.
    fn says(other: &End, setup: &str, sends: bool) -> String {
        let way = if sends { "sendrecv" } else { "recvonly" };
        let mut t = format!(
            "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0 1 2\r\na=ice-ufrag:{}\r\n\
             a=ice-pwd:{}\r\na=fingerprint:sha-256 {}\r\na=setup:{setup}\r\n",
            other.name.0, other.name.1, other.print
        );
        let head = "UDP/TLS/RTP/SAVPF";
        t += &format!(
            "m=audio 9 {head} 111\r\nc=IN IP4 0.0.0.0\r\na=mid:0\r\na={way}\r\na=rtcp-mux\r\n\
             a=extmap:3 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01\r\n\
             a=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=rtpmap:111 opus/48000/2\r\n\
             a=rtcp-fb:111 transport-cc\r\n"
        );
        t += &format!(
            "m=video 9 {head} 96 97\r\nc=IN IP4 0.0.0.0\r\na=mid:1\r\na={way}\r\na=rtcp-mux\r\n\
             a=extmap:3 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01\r\n\
             a=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\na=rtpmap:96 VP8/90000\r\n\
             a=rtcp-fb:96 transport-cc\r\na=rtcp-fb:96 nack\r\na=rtcp-fb:96 nack pli\r\na=rtpmap:97 rtx/90000\r\n\
             a=fmtp:97 apt=96\r\n"
        );
        t + "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 0.0.0.0\r\na=mid:2\r\na=sctp-port:5000\r\n\
             a=max-message-size:262144\r\n"
    }

    /// What was lost comes again, so that no picture is missing.
    #[test]
    fn a_bad_line() {
        LOSES.set(20);
        let (a, b) = (end(), end());
        a.peer.order(Order::Gather(Vec::new(), false));
        b.peer.order(Order::Gather(Vec::new(), false));
        let streams = vec![Stream { section: "1".into(), number: 1001, again: Some(1002), size: None }];
        // As it is when each side tells its numbers.
        let numbers = "a=mid:1\r\na=ssrc-group:FID 1001 1002\r\na=ssrc:1001 cname:x\r\na=ssrc:1002 cname:x\r\n";
        let text = says(&a, "passive", true).replace("a=mid:1\r\n", numbers);
        a.peer.order(Order::Agree { text: says(&b, "active", true), leads: true, streams, creds: a.name.clone() });
        b.peer.order(Order::Agree { text, leads: false, streams: Vec::new(), creds: b.name.clone() });
        a.peer.order(Order::Show("1".into(), 96, Some(Codec::Vp8)));
        let (mut shown, mut pictures, mut since) = (0, 0, None);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) && shown < 150 {
            for (one, other) in [(&a, &b), (&b, &a)] {
                for h in one.news.try_iter() {
                    match h {
                        Happened::Candidate(line, _) => other.peer.order(Order::Candidate(line)),
                        Happened::Picture(..) => {
                            pictures += 1;
                            since.get_or_insert(shown);
                        }
                        _ => {}
                    }
                }
            }
            if a.peer.is_wanted("1") {
                let noise =
                    (0..320 * 240u32).flat_map(|i| [(i.wrapping_mul(2_654_435_761 + shown) >> 24) as u8, 90, 9, 255]);
                a.peer.show("1", Planes::from_rgba(&noise.collect::<Vec<_>>(), 320, 240).expect("planes"));
                shown += 1;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let all = shown - since.unwrap_or(shown);
        assert!(all > 100 && pictures > all * 8 / 10, "{pictures} of {all}");
    }

    #[test]
    fn a_call() {
        let (a, b) = (end(), end());
        let streams = |k: u32| {
            [("0", None), ("1", Some(k + 2))]
                .map(|(s, again)| Stream {
                    section: s.into(),
                    number: k + s.len() as u32 * again.map_or(5, |_| 1),
                    again,
                    size: None,
                })
                .to_vec()
        };
        a.peer.order(Order::Gather(Vec::new(), false));
        b.peer.order(Order::Gather(Vec::new(), false));
        a.peer.order(Order::Agree {
            text: says(&b, "active", true),
            leads: true,
            streams: streams(1000),
            creds: a.name.clone(),
        });
        b.peer.order(Order::Agree {
            text: says(&a, "passive", true),
            leads: false,
            streams: streams(2000),
            creds: b.name.clone(),
        });
        // A tone and a few pictures go from one to the other.
        let (source, on) = (Arc::new(Tap::default()), Arc::new(AtomicBool::new(true)));
        a.peer.order(Order::Speak("0".into(), 111, 1, Some((source.clone(), on))));
        a.peer.order(Order::Show("1".into(), 96, Some(Codec::Vp8)));
        let cable = Arc::new(Cable::live(super::super::sound::RATE));
        let heard = Arc::new(Tap::default());
        cable.listen(&heard, super::super::sound::RATE);
        b.peer.order(Order::Hear("0".into(), cable));
        a.peer.order(Order::Channel(NewChannel {
            number: 7,
            label: "talk".into(),
            protocol: "p".into(),
            ordered: false,
            lifetime: None,
            tries: Some(3),
            agreed: None,
        }));
        let (mut pictures, mut said, mut answered, mut opened) = (0, 0, 0, 0);
        let (mut all, mut time): (Vec<Frame>, usize) = (Vec::new(), 0);
        let mut linked = [false; 2];
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) && !(pictures > 5 && answered == 20 && all.len() > 60_000) {
            for (k, (one, other)) in [(&a, &b), (&b, &a)].into_iter().enumerate() {
                for h in one.news.try_iter() {
                    match h {
                        Happened::Candidate(line, _) => {
                            assert!(line.contains(".local ") && line.contains("typ host"), "{line}");
                            other.peer.order(Order::Candidate(line));
                        }
                        Happened::Link(Link::Connected | Link::Completed) => linked[k] = true,
                        Happened::Link(Link::Failed) => panic!("the line is broken"),
                        Happened::Open(7, _) => {
                            for i in 0..20u8 {
                                one.peer.order(Order::Say(7, i % 2 == 0, vec![i; 60_000]));
                            }
                        }
                        Happened::Offered { number, config, .. } => {
                            assert_eq!((config.label.as_str(), config.protocol.as_str()), ("talk", "p"));
                            assert_eq!((config.ordered, config.tries, config.lifetime), (false, Some(3), None));
                            opened = number;
                        }
                        Happened::Said(n, binary, data) if k == 1 => {
                            assert!(n == opened && binary == (data[0] % 2 == 0) && data.len() == 60_000);
                            said += 1;
                            one.peer.order(Order::Say(n, false, b"yes".to_vec()));
                        }
                        Happened::Said(7, false, data) => answered += usize::from(data == b"yes"),
                        Happened::Picture(s, p) => {
                            assert!(s == "1" && p.width == 320 && p.height == 240);
                            pictures += 1;
                        }
                        _ => {}
                    }
                }
            }
            let now = start.elapsed().as_millis() as usize * 48;
            source.push((time..now).map(|i| [(i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5; 2]));
            time = now;
            if a.peer.is_wanted("1") {
                let grey = (start.elapsed().as_millis() / 20 % 200) as u8;
                a.peer.show("1", Planes::from_rgba(&[grey, 90, 200, 255].repeat(320 * 240), 320, 240).expect("planes"));
            }
            all.extend(heard.take());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(linked == [true; 2] && said == 20 && answered == 20, "{linked:?} {said} {answered}");
        assert!(pictures > 5 && all.len() > 60_000, "{pictures} {}", all.len());
        let end = &all[all.len() - 20_000..];
        let loud = (end.iter().map(|f| f[0] * f[0]).sum::<f32>() / end.len() as f32).sqrt();
        assert!((0.25..0.4).contains(&loud), "{loud}");
        a.peer.order(Order::Hang(7));
        let gone = |h: &Happened| matches!(h, Happened::Hung(n) if *n == opened);
        assert!(std::iter::from_fn(|| b.news.recv_timeout(Duration::from_secs(5)).ok()).any(|h| gone(&h)));
        drop(a);
        assert!(
            std::iter::from_fn(|| b.news.recv_timeout(Duration::from_secs(5)).ok())
                .any(|h| matches!(h, Happened::Closed))
        );
    }
}
