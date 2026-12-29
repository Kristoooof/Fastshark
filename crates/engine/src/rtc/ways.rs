//! The ways out of the computer for peers. In the browser this lies on the
//! other side of the walls, so it believes nothing: packets only go to who has
//! shown that it wants them.

use super::line::Line;
use super::stun;
use crate::fast::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq)]
pub enum Act {
    /// Opens a socket on each way, once.
    Open,
    /// On which of them, to whom.
    Send(u8, SocketAddr, Vec<u8>),
    /// Looks for the addresses of a name.
    Find(String),
    /// Gives a socket a name, for others who shall not see its address.
    Name(u8, String),
    /// Opens a line to a server that takes packets one after the other, as this
    /// way, for nets without UDP. The name if it shall be a safe one.
    Line(u8, SocketAddr, Option<String>),
}

#[derive(Debug, PartialEq)]
pub enum News {
    Open(Vec<SocketAddr>),
    Came(u8, SocketAddr, Vec<u8>),
    Found(String, Vec<IpAddr>),
    /// This line is closed, or could not be opened.
    Lost(u8),
}

pub type Tell = Arc<dyn Fn(News) + Send + Sync>;

pub trait Ways: Send {
    fn act(&self, a: Act);
}

pub type Open = dyn Fn(Tell) -> Option<Box<dyn Ways>> + Send + Sync;
/// Who opens them, if this process may not.
pub static HOST: OnceLock<Box<Open>> = OnceLock::new();

pub fn open(tell: Tell) -> Option<Box<dyn Ways>> {
    match HOST.get() {
        Some(h) => h(tell),
        None => Some(Box::new(Direct::new(tell))),
    }
}

/// Longest packet: what fits into one on every way.
const LONGEST: usize = 1500;
/// Strangers that may be asked, for each connection.
const MAX_STRANGERS: usize = 200;
/// Questions to strangers in a second.
const MAX_QUESTIONS: u32 = 100;
/// Lines open at the same time, and the number of the first one.
const MAX_LINES: usize = 4;
pub const LINES: u8 = 128;
/// Names looked for at the same time.
const MAX_SEARCHES: usize = 16;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whom may a page talk to?
#[derive(Default)]
struct Gate {
    /// Those who have answered, or the questions they have not answered yet.
    known: HashMap<SocketAddr, Option<Vec<stun::Id>>>,
    since: Option<Instant>,
    count: u32,
}

impl Gate {
    /// Others only wait for WebRTC on ports like these.
    fn is_place(to: &SocketAddr) -> bool {
        let good = match to.ip() {
            IpAddr::V4(v) => !v.is_broadcast() && !v.is_multicast() && !v.is_unspecified(),
            IpAddr::V6(v) => !v.is_multicast() && !v.is_unspecified(),
        };
        good && (to.port() >= 1024 || matches!(to.port(), 53 | 80 | 443))
    }

    fn may_go(&mut self, to: SocketAddr, data: &[u8], now: Instant) -> bool {
        if data.is_empty() || data.len() > LONGEST || !Gate::is_place(&to) {
            return false;
        }
        if let Some(None) = self.known.get(&to) {
            return true;
        }
        // A stranger only gets questions, and not many.
        let Some((kind, id)) = stun::header(data) else { return false };
        let is_question = matches!(kind, stun::kind::BINDING | stun::kind::ALLOCATE);
        let is_answer = kind == stun::kind::BINDING | stun::kind::GOOD || kind == stun::kind::BINDING | stun::kind::BAD;
        if !(is_question || is_answer) || data.len() > 600 {
            return false;
        }
        if self.since.is_none_or(|s| now.duration_since(s) >= Duration::from_secs(1)) {
            (self.since, self.count) = (Some(now), 0);
        }
        self.count += 1;
        if self.count > MAX_QUESTIONS || self.known.len() >= MAX_STRANGERS && !self.known.contains_key(&to) {
            return false;
        }
        if let Some(asked) = self.known.entry(to).or_insert_with(|| Some(Vec::new()))
            && is_question
        {
            if asked.len() >= 32 {
                asked.remove(0);
            }
            asked.push(id);
        }
        true
    }

    fn may_come(&mut self, from: SocketAddr, data: &[u8]) -> bool {
        let known = self.known.get_mut(&from);
        if let Some(None) = known {
            return true;
        }
        let Some((kind, id)) = stun::header(data) else { return false };
        if let Some(asked) = known
            && kind & stun::kind::GOOD != 0
            && asked.as_ref().is_some_and(|l| l.contains(&id))
        {
            *asked = None;
        }
        true
    }
}

/// Sockets of this process.
pub struct Direct {
    inner: Arc<Inner>,
}

struct Inner {
    tell: Tell,
    sockets: Mutex<Option<Vec<Arc<UdpSocket>>>>,
    gate: Mutex<Gate>,
    over: AtomicBool,
    searches: Mutex<usize>,
    lines: Mutex<HashMap<u8, Arc<Line>>>,
}

/// Names that pages have for the sockets in here.
fn names() -> MutexGuard<'static, Vec<(String, IpAddr)>> {
    static NAMES: Mutex<Vec<(String, IpAddr)>> = Mutex::new(Vec::new());
    lock(&NAMES)
}

/// As scripts write it: a random number and `.local`.
pub fn is_secret_name(n: &str) -> bool {
    n.strip_suffix(".local").is_some_and(|n| n.len() == 36 && n.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
}

/// Our own address on the way there. Nothing is sent for that.
fn own_address(away: &str) -> Option<IpAddr> {
    let any = if away.starts_with('[') { "[::]:0" } else { "0.0.0.0:0" };
    let s = UdpSocket::bind(any).ok()?;
    s.connect(away).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

impl Direct {
    pub fn new(tell: Tell) -> Direct {
        let inner = Inner {
            tell,
            sockets: Mutex::default(),
            gate: Mutex::default(),
            over: AtomicBool::new(false),
            searches: Mutex::new(0),
            lines: Mutex::default(),
        };
        Direct { inner: Arc::new(inner) }
    }

    fn open(&self) {
        let mut all = lock(&self.inner.sockets);
        if all.is_some() {
            return;
        }
        // Without a network, two pages of this computer may still talk.
        let mut ips: Vec<IpAddr> = ["192.0.2.1:9", "[2001:db8::1]:9"].iter().filter_map(|a| own_address(a)).collect();
        if ips.is_empty() {
            ips.push(Ipv4Addr::LOCALHOST.into());
        }
        let sockets: Vec<Arc<UdpSocket>> =
            ips.into_iter().filter_map(|ip| UdpSocket::bind((ip, 0)).ok()).map(Arc::new).collect();
        for (i, s) in sockets.iter().enumerate() {
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let (s, inner) = (s.clone(), self.inner.clone());
            let read = move || inner.read(i as u8, &s);
            let _ = std::thread::Builder::new().name("udp".into()).stack_size(128 << 10).spawn(read);
        }
        let addresses = sockets.iter().filter_map(|s| s.local_addr().ok()).collect();
        *all = Some(sockets);
        drop(all);
        (self.inner.tell)(News::Open(addresses));
    }

    fn line(&self, i: u8, to: SocketAddr, name: Option<String>) {
        let inner = self.inner.clone();
        let (mut lines, tell) = (lock(&inner.lines), inner.tell.clone());
        if i < LINES || lines.len() >= MAX_LINES || lines.contains_key(&i) || !Gate::is_place(&to) {
            return tell(News::Lost(i));
        }
        let line = Arc::new(Line::new(to));
        lines.insert(i, line.clone());
        drop(lines);
        let work = move || {
            line.run(name.as_deref(), &mut |b| {
                if b.len() <= LONGEST && lock(&inner.gate).may_come(to, &b) {
                    (inner.tell)(News::Came(i, to, b));
                }
            });
            if !inner.over.load(Ordering::Relaxed) {
                lock(&inner.lines).remove(&i);
                (inner.tell)(News::Lost(i));
            }
        };
        if std::thread::Builder::new().name("line".into()).stack_size(512 << 10).spawn(work).is_err() {
            tell(News::Lost(i));
        }
    }

    fn find(&self, name: String) {
        let own = names().iter().find(|n| n.0 == name).map(|n| n.1);
        if let Some(ip) = own {
            (self.inner.tell)(News::Found(name, vec![ip]));
            return;
        }
        let inner = self.inner.clone();
        {
            let mut n = lock(&inner.searches);
            if *n >= MAX_SEARCHES || name.len() > 255 {
                return (inner.tell)(News::Found(name, Vec::new()));
            }
            *n += 1;
        }
        let search = move || {
            let found = (name.as_str(), 0).to_socket_addrs().map(|l| l.map(|a| a.ip()).take(8).collect());
            *lock(&inner.searches) -= 1;
            (inner.tell)(News::Found(name, found.unwrap_or_default()));
        };
        let _ = std::thread::Builder::new().name("names".into()).stack_size(256 << 10).spawn(search);
    }
}

impl Inner {
    fn read(&self, i: u8, s: &UdpSocket) {
        let mut b = [0; 2048];
        while !self.over.load(Ordering::Relaxed) {
            match s.recv_from(&mut b) {
                Ok((n, from)) => {
                    if n <= LONGEST && lock(&self.gate).may_come(from, &b[..n]) {
                        (self.tell)(News::Came(i, from, b[..n].to_vec()));
                    }
                }
                // On Windows also if the other side of an earlier packet does
                // not exist.
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}

impl Ways for Direct {
    fn act(&self, a: Act) {
        match a {
            Act::Open => self.open(),
            Act::Line(i, to, name) => self.line(i, to, name),
            Act::Send(i, to, data) if i >= LINES => {
                let line = lock(&self.inner.lines).get(&i).cloned();
                if let Some(l) = line.filter(|l| l.to == to)
                    && lock(&self.inner.gate).may_go(to, &data, Instant::now())
                {
                    l.send(&data);
                }
            }
            Act::Send(i, to, data) => {
                let all = lock(&self.inner.sockets);
                let Some(s) = all.as_ref().and_then(|l| l.get(usize::from(i))) else { return };
                if lock(&self.inner.gate).may_go(to, &data, Instant::now()) {
                    let _ = s.send_to(&data, to);
                }
            }
            Act::Find(n) => self.find(n),
            Act::Name(i, n) => {
                let all = lock(&self.inner.sockets);
                let s = all.as_ref().and_then(|l| l.get(usize::from(i))).and_then(|s| s.local_addr().ok());
                let mut names = names();
                if let Some(a) = s.filter(|_| is_secret_name(&n) && names.iter().all(|x| x.0 != n)) {
                    if names.len() >= 4096 {
                        names.remove(0);
                    }
                    names.push((n, a.ip()));
                }
            }
        }
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        self.inner.over.store(true, Ordering::Relaxed);
        lock(&self.inner.lines).drain().for_each(|(_, l)| l.close());
    }
}

#[cfg(test)]
mod tests {
    use super::super::stun::{Draft, kind, new_id};
    use super::*;

    #[test]
    fn strangers_only_get_questions() {
        let (mut g, now) = (Gate::default(), Instant::now());
        let to: SocketAddr = "10.0.0.7:5000".parse().expect("an address");
        let id = new_id();
        let ask = Draft::new(kind::BINDING, id).finish();
        assert!(!g.may_go(to, b"GET / HTTP/1.1", now) && !g.may_come(to, b"something"));
        assert!(!g.may_go(to, &Draft::new(kind::SEND, id).finish(), now));
        assert!(g.may_go(to, &ask, now) && !g.may_go(to, b"media", now));
        // An answer to another question opens nothing.
        assert!(g.may_come(to, &Draft::new(kind::BINDING | kind::GOOD, new_id()).finish()) && !g.may_go(to, b"x", now));
        assert!(g.may_come(to, &Draft::new(kind::BINDING | kind::GOOD, id).finish()) && g.may_go(to, b"media", now));
        assert!(g.may_come(to, b"media") && !g.may_go(to, &[0; 1501], now));
        for bad in ["10.0.0.7:25", "255.255.255.255:5000", "224.0.0.1:5000", "0.0.0.0:5000", "[ff02::1]:5000"] {
            assert!(!g.may_go(bad.parse().expect("an address"), &ask, now), "{bad}");
        }
        let all = (0..500u16).filter(|i| g.may_go(SocketAddr::new([10, 0, 1, 1].into(), 2000 + i), &ask, now)).count();
        assert!(all < 100);
    }

    #[test]
    fn two_sockets_meet() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let tell: Tell = Arc::new(move |n| drop(lock(&tx).send(n)));
        let wait = || rx.recv_timeout(Duration::from_secs(5)).expect("news");
        let (a, b) = (Direct::new(tell.clone()), Direct::new(tell));
        a.act(Act::Open);
        let News::Open(first) = wait() else { panic!() };
        b.act(Act::Open);
        let News::Open(second) = wait() else { panic!() };
        let ask = Draft::new(kind::BINDING, new_id()).finish();
        a.act(Act::Send(0, second[0], ask.clone()));
        assert_eq!(wait(), News::Came(0, first[0], ask));
        let name = "01234567-89ab-cdef-0123-456789abcdef.local".to_string();
        a.act(Act::Name(0, name.clone()));
        b.act(Act::Find(name.clone()));
        assert_eq!(wait(), News::Found(name, vec![first[0].ip()]));
        assert!(!is_secret_name("printer.local"));
    }
}
