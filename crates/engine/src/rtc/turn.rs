//! A server that passes packets on, for two who cannot reach each other.

use super::stun::{Draft, Id, Message, about, key, kind, new_id};
use crate::fast::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

/// How often a question is asked again.
const TRIES: u32 = 6;
/// Whom the server lets through is forgotten after five minutes.
const PERMISSION: Duration = Duration::from_secs(240);
/// Packets that wait until the server lets them through.
const MAX_WAITING: usize = 32;

enum Ask {
    Place,
    Refresh,
    Let(IpAddr),
    Channel(SocketAddr, u16),
}

struct Asked {
    what: Ask,
    data: Vec<u8>,
    again: Instant,
    tries: u32,
}

#[derive(PartialEq)]
enum State {
    Asking,
    Ready,
    Over,
}

pub struct Relay {
    /// On which socket, and where the server is.
    pub way: u8,
    pub server: SocketAddr,
    user: String,
    password: String,
    realm: String,
    nonce: Vec<u8>,
    key: Option<[u8; 16]>,
    state: State,
    /// Our address on the server, and that of our socket as it sees it.
    pub place: Option<(SocketAddr, SocketAddr)>,
    lets: HashMap<IpAddr, Option<Instant>>,
    channels: HashMap<SocketAddr, (u16, bool)>,
    asked: HashMap<Id, Asked>,
    waiting: Vec<(SocketAddr, Vec<u8>)>,
    refresh: Option<Instant>,
    /// For the server.
    pub out: Vec<Vec<u8>>,
}

pub enum Came {
    /// From this peer.
    Data(SocketAddr, Vec<u8>),
    /// The server has made a place for us.
    Ready,
    Failed(u16),
    Nothing,
}

impl Relay {
    pub fn new(way: u8, server: SocketAddr, user: &str, password: &str, now: Instant) -> Relay {
        let mut r = Relay {
            way,
            server,
            user: user.into(),
            password: password.into(),
            realm: String::new(),
            nonce: Vec::new(),
            key: None,
            state: State::Asking,
            place: None,
            lets: HashMap::default(),
            channels: HashMap::default(),
            asked: HashMap::default(),
            waiting: Vec::new(),
            refresh: None,
            out: Vec::new(),
        };
        r.ask(Ask::Place, now);
        r
    }

    fn ask(&mut self, what: Ask, now: Instant) {
        let id = new_id();
        let d = match &what {
            Ask::Place => Draft::new(kind::ALLOCATE, id).put(about::TRANSPORT, &[17, 0, 0, 0]),
            Ask::Refresh => Draft::new(kind::REFRESH, id).put(about::LIFETIME, &600u32.to_be_bytes()),
            Ask::Let(ip) => Draft::new(kind::PERMISSION, id).address(about::PEER, SocketAddr::new(*ip, 0)),
            Ask::Channel(to, n) => {
                let [a, b] = n.to_be_bytes();
                Draft::new(kind::CHANNEL, id).put(about::NUMBER, &[a, b, 0, 0]).address(about::PEER, *to)
            }
        };
        let data = match &self.key {
            None => d.finish(),
            Some(k) => {
                let d = d.put(about::USER, self.user.as_bytes()).put(about::REALM, self.realm.as_bytes());
                d.put(about::NONCE, &self.nonce).signed(k)
            }
        };
        self.out.push(data.clone());
        self.asked.insert(id, Asked { what, data, again: now + Duration::from_millis(500), tries: 1 });
    }

    /// Sends something to a peer.
    pub fn send(&mut self, to: SocketAddr, data: &[u8], now: Instant) {
        if self.state != State::Ready {
            return;
        }
        match self.lets.get(&to.ip()) {
            Some(Some(_)) => {}
            known => {
                if known.is_none() {
                    self.lets.insert(to.ip(), None);
                    self.ask(Ask::Let(to.ip()), now);
                }
                if self.waiting.len() < MAX_WAITING {
                    self.waiting.push((to, data.to_vec()));
                }
                return;
            }
        }
        self.pass(to, data);
        if !self.channels.contains_key(&to) && self.channels.len() < 1000 {
            let n = 0x4000 + self.channels.len() as u16;
            self.channels.insert(to, (n, false));
            self.ask(Ask::Channel(to, n), now);
        }
    }

    fn pass(&mut self, to: SocketAddr, data: &[u8]) {
        let packet = if let Some((n, true)) = self.channels.get(&to) {
            let mut b = n.to_be_bytes().to_vec();
            b.extend((data.len() as u16).to_be_bytes());
            b.extend(data);
            b
        } else {
            Draft::new(kind::SEND, new_id()).address(about::PEER, to).put(about::DATA, data).finish()
        };
        self.out.push(packet);
    }

    /// Something came from the server.
    pub fn came(&mut self, b: &[u8], now: Instant) -> Came {
        if let [a @ 0x40..=0x7F, c, d, e, rest @ ..] = b {
            let (n, length) = (u16::from_be_bytes([*a, *c]), usize::from(u16::from_be_bytes([*d, *e])));
            let from = self.channels.iter().find(|x| x.1.0 == n).map(|x| *x.0);
            return match (from, rest.get(..length)) {
                (Some(from), Some(data)) => Came::Data(from, data.to_vec()),
                _ => Came::Nothing,
            };
        }
        let Some(m) = Message::parse(b) else { return Came::Nothing };
        if m.kind == kind::DATA {
            return match (m.address(about::PEER), m.get(about::DATA)) {
                (Some(from), Some(data)) if self.lets.contains_key(&from.ip()) => Came::Data(from, data.to_vec()),
                _ => Came::Nothing,
            };
        }
        let Some(asked) = self.asked.remove(&m.id) else { return Came::Nothing };
        if m.kind & kind::BAD == kind::BAD {
            return self.refused(asked.what, &m, now);
        }
        match asked.what {
            Ask::Place => {
                let (Some(place), Some(own)) = (m.address(about::RELAYED), m.mapped()) else {
                    self.state = State::Over;
                    return Came::Failed(0);
                };
                (self.place, self.state) = (Some((place, own)), State::Ready);
                self.lives(&m, now);
                return Came::Ready;
            }
            Ask::Refresh => self.lives(&m, now),
            Ask::Let(ip) => {
                self.lets.insert(ip, Some(now + PERMISSION));
                let (go, stay): (Vec<_>, Vec<_>) = self.waiting.drain(..).partition(|w| w.0.ip() == ip);
                self.waiting = stay;
                go.into_iter().for_each(|(to, data)| self.pass(to, &data));
            }
            Ask::Channel(to, n) => drop(self.channels.insert(to, (n, true))),
        }
        Came::Nothing
    }

    fn lives(&mut self, m: &Message, now: Instant) {
        let long = m.number(about::LIFETIME).unwrap_or(600).clamp(60, 3600);
        self.refresh = Some(now + Duration::from_secs(u64::from(long) * 3 / 4));
    }

    fn refused(&mut self, what: Ask, m: &Message, now: Instant) -> Came {
        let error = m.error().unwrap_or(0);
        // It wants to know who we are, or has forgotten it.
        let is_first = self.key.is_none();
        if (error == 401 && is_first || error == 438)
            && let (Some(realm), Some(nonce)) = (m.get(about::REALM), m.get(about::NONCE))
        {
            self.realm = String::from_utf8_lossy(realm).into_owned();
            self.nonce = nonce.to_vec();
            self.key = Some(key(&self.user, &self.realm, &self.password));
            self.ask(what, now);
            return Came::Nothing;
        }
        match what {
            Ask::Place => {
                self.state = State::Over;
                Came::Failed(error)
            }
            // The usual way still works.
            Ask::Channel(..) => Came::Nothing,
            Ask::Let(ip) => {
                self.waiting.retain(|w| w.0.ip() != ip);
                Came::Nothing
            }
            Ask::Refresh => Came::Nothing,
        }
    }

    /// Does what is due. Returns whether the server does not answer at all.
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut lost = Vec::new();
        for (id, a) in &mut self.asked {
            if a.again > now {
                continue;
            }
            if a.tries >= TRIES {
                lost.push(*id);
                continue;
            }
            a.again = now + Duration::from_millis(500 << a.tries.min(3));
            a.tries += 1;
            self.out.push(a.data.clone());
        }
        let mut is_over = false;
        for a in lost.iter().filter_map(|id| self.asked.remove(id)) {
            if let Ask::Place = a.what {
                (self.state, is_over) = (State::Over, true);
            }
        }
        if self.state == State::Ready {
            if self.refresh.is_some_and(|r| r <= now) {
                self.refresh = Some(now + Duration::from_secs(60));
                self.ask(Ask::Refresh, now);
            }
            let due: Vec<IpAddr> = self.lets.iter().filter(|l| l.1.is_some_and(|t| t <= now)).map(|l| *l.0).collect();
            for ip in due {
                self.lets.insert(ip, Some(now + PERMISSION));
                self.ask(Ask::Let(ip), now);
                let all: Vec<_> = self.channels.iter().filter(|c| c.0.ip() == ip).map(|c| (*c.0, c.1.0)).collect();
                all.into_iter().for_each(|(to, n)| self.ask(Ask::Channel(to, n), now));
            }
        }
        is_over
    }

    /// When [`tick`](Self::tick) has something to do.
    pub fn next(&self) -> Option<Instant> {
        let lets = self.lets.values().copied().flatten();
        self.asked.values().map(|a| a.again).chain(lets).chain(self.refresh).min()
    }

    /// Gives the place back.
    pub fn close(&mut self) {
        if let (State::Ready, Some(k)) = (&self.state, &self.key) {
            let d = Draft::new(kind::REFRESH, new_id()).put(about::LIFETIME, &[0; 4]);
            let d = d.put(about::USER, self.user.as_bytes()).put(about::REALM, self.realm.as_bytes());
            self.out.push(d.put(about::NONCE, &self.nonce).signed(k));
        }
        self.state = State::Over;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that answers as the standard says.
    fn answer(b: &[u8], place: SocketAddr, own: SocketAddr) -> Option<Vec<u8>> {
        let m = Message::parse(b)?;
        if m.kind == kind::SEND {
            return None;
        }
        if m.get(about::SIGNED).is_none() {
            let d = Draft::new(m.kind | kind::BAD, m.id).put(about::ERROR, &[0, 0, 4, 1]);
            return Some(d.put(about::REALM, b"here").put(about::NONCE, b"once").finish());
        }
        assert_eq!((m.get(about::USER), m.get(about::NONCE)), (Some(&b"me"[..]), Some(&b"once"[..])));
        let d = Draft::new(m.kind | kind::GOOD, m.id);
        Some(match m.kind {
            kind::ALLOCATE => d.address(about::RELAYED, place).address(about::HIDDEN, own).finish(),
            _ => d.finish(),
        })
    }

    #[test]
    fn passes_packets_on() {
        let a = |s: &str| s.parse::<SocketAddr>().expect("an address");
        let (server, place, own, peer) = (a("9.9.9.9:3478"), a("9.9.9.9:50000"), a("8.8.8.8:1"), a("7.7.7.7:77"));
        let now = Instant::now();
        let mut r = Relay::new(0, server, "me", "secret", now);
        let mut ready = false;
        let mut run = |r: &mut Relay| {
            let mut left = Vec::new();
            while !r.out.is_empty() {
                for b in std::mem::take(&mut r.out) {
                    match answer(&b, place, own) {
                        Some(back) => ready |= matches!(r.came(&back, now), Came::Ready),
                        None => left.push(b),
                    }
                }
            }
            left
        };
        assert!(run(&mut r).is_empty() && r.place == Some((place, own)));
        r.send(peer, b"one", now);
        let first = run(&mut r);
        let m = Message::parse(&first[0]).expect("a message");
        assert_eq!((first.len(), m.address(about::PEER), m.get(about::DATA)), (1, Some(peer), Some(&b"one"[..])));
        r.send(peer, b"two", now);
        assert_eq!(run(&mut r).len(), 1);
        r.send(peer, b"three", now);
        let rest = run(&mut r);
        assert_eq!(rest.last().map(Vec::as_slice), Some(&b"\x40\0\0\x05three"[..]));
        assert!(matches!(r.came(b"\x40\0\0\x02hi", now), Came::Data(p, d) if p == peer && d == b"hi"));
        for bad in [&b"\x40\0\0\x09hi"[..], b"\x41\0\0\0", b"", b"\0", &[0x7F; 3]] {
            assert!(matches!(r.came(bad, now), Came::Nothing));
        }
        assert!(ready && r.next().is_some() && !r.tick(now + Duration::from_secs(1000)));
    }

    #[test]
    fn gives_up() {
        let mut now = Instant::now();
        let mut r = Relay::new(0, "9.9.9.9:3478".parse().expect("an address"), "", "", now);
        let mut sent = 0;
        while !r.tick(now) {
            sent += std::mem::take(&mut r.out).len();
            now = r.next().expect("something to do");
        }
        assert_eq!(sent, TRIES as usize);
    }
}
