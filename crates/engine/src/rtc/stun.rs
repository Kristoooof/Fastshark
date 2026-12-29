//! Messages of STUN and TURN: what does my address look like from outside, and
//! a server that passes everything on where there is no direct way.

use aws_lc_rs::hmac;
use std::net::{IpAddr, SocketAddr};

const COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

pub mod kind {
    pub const BINDING: u16 = 0x0001;
    pub const ALLOCATE: u16 = 0x0003;
    pub const REFRESH: u16 = 0x0004;
    pub const PERMISSION: u16 = 0x0008;
    pub const CHANNEL: u16 = 0x0009;
    pub const SEND: u16 = 0x0016;
    pub const DATA: u16 = 0x0017;
    /// Added to a request, that is the answer.
    pub const GOOD: u16 = 0x0100;
    pub const BAD: u16 = 0x0110;
}

pub mod about {
    pub const MAPPED: u16 = 0x0001;
    pub const USER: u16 = 0x0006;
    pub const SIGNED: u16 = 0x0008;
    pub const ERROR: u16 = 0x0009;
    pub const NUMBER: u16 = 0x000C;
    pub const LIFETIME: u16 = 0x000D;
    pub const PEER: u16 = 0x0012;
    pub const DATA: u16 = 0x0013;
    pub const REALM: u16 = 0x0014;
    pub const NONCE: u16 = 0x0015;
    pub const RELAYED: u16 = 0x0016;
    pub const TRANSPORT: u16 = 0x0019;
    pub const HIDDEN: u16 = 0x0020;
}

pub type Id = [u8; 12];

pub fn new_id() -> Id {
    let mut id = [0; 12];
    let _ = getrandom::fill(&mut id);
    id
}

/// What a message is and which one it belongs to, if it looks like one at all.
pub fn header(b: &[u8]) -> Option<(u16, Id)> {
    let (kind, length) = (u16::from_be_bytes([*b.first()?, *b.get(1)?]), u16::from_be_bytes([*b.get(2)?, *b.get(3)?]));
    let fits = kind < 0x4000 && length % 4 == 0 && b.len() == 20 + usize::from(length) && b[4..8] == COOKIE;
    if fits { Some((kind, b[8..20].try_into().ok()?)) } else { None }
}

#[derive(Debug)]
pub struct Message<'a> {
    pub kind: u16,
    pub id: Id,
    parts: Vec<(u16, &'a [u8])>,
}

impl<'a> Message<'a> {
    pub fn parse(b: &'a [u8]) -> Option<Message<'a>> {
        let (kind, id) = header(b)?;
        let (mut rest, mut parts) = (&b[20..], Vec::new());
        while let [a, b, c, d, more @ ..] = rest {
            let n = usize::from(u16::from_be_bytes([*c, *d]));
            parts.push((u16::from_be_bytes([*a, *b]), more.get(..n)?));
            rest = more.get(n.next_multiple_of(4)..).unwrap_or_default();
        }
        Some(Message { kind, id, parts })
    }

    pub fn get(&self, what: u16) -> Option<&'a [u8]> {
        self.parts.iter().find(|p| p.0 == what).map(|p| p.1)
    }

    pub fn number(&self, what: u16) -> Option<u32> {
        Some(u32::from_be_bytes(self.get(what)?.try_into().ok()?))
    }

    pub fn error(&self) -> Option<u16> {
        let v = self.get(about::ERROR)?;
        Some(u16::from(v.get(2)? & 7) * 100 + u16::from(*v.get(3)?))
    }

    /// An address, which is hidden from those who change addresses on the way.
    pub fn address(&self, what: u16) -> Option<SocketAddr> {
        let v = self.get(what)?;
        let mut key = [0; 16];
        if what != about::MAPPED {
            key[..4].copy_from_slice(&COOKIE);
            key[4..].copy_from_slice(&self.id);
        }
        let port = u16::from_be_bytes([v.get(2)? ^ key[0], v.get(3)? ^ key[1]]);
        let plain = |i: usize| v.get(4 + i).map(|b| b ^ key[i]);
        let ip: IpAddr = match v.get(1)? {
            1 => [plain(0)?, plain(1)?, plain(2)?, plain(3)?].into(),
            2 => {
                let mut all = [0; 16];
                for (i, b) in all.iter_mut().enumerate() {
                    *b = plain(i)?;
                }
                all.into()
            }
            _ => return None,
        };
        Some(SocketAddr::new(ip, port))
    }

    /// The outer address of whoever asked.
    pub fn mapped(&self) -> Option<SocketAddr> {
        self.address(about::HIDDEN).or_else(|| self.address(about::MAPPED))
    }
}

/// A message that is being written.
pub struct Draft(Vec<u8>, Id);

impl Draft {
    pub fn new(kind: u16, id: Id) -> Draft {
        let mut b = kind.to_be_bytes().to_vec();
        b.extend([0, 0]);
        b.extend(COOKIE);
        b.extend(id);
        Draft(b, id)
    }

    pub fn put(mut self, what: u16, v: &[u8]) -> Draft {
        self.0.extend(what.to_be_bytes());
        self.0.extend((v.len() as u16).to_be_bytes());
        self.0.extend(v);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        self
    }

    pub fn address(self, what: u16, a: SocketAddr) -> Draft {
        let mut key = COOKIE.to_vec();
        key.extend(self.1);
        let ip = match a.ip() {
            IpAddr::V4(v) => v.octets().to_vec(),
            IpAddr::V6(v) => v.octets().to_vec(),
        };
        let mut v = vec![0, if a.is_ipv4() { 1 } else { 2 }];
        v.extend(a.port().to_be_bytes().iter().zip(&key).map(|(a, b)| a ^ b));
        v.extend(ip.iter().zip(&key).map(|(a, b)| a ^ b));
        self.put(what, &v)
    }

    fn with_length(mut self, more: usize) -> Draft {
        let n = (self.0.len() - 20 + more) as u16;
        self.0[2..4].copy_from_slice(&n.to_be_bytes());
        self
    }

    pub fn finish(self) -> Vec<u8> {
        self.with_length(0).0
    }

    /// With the proof that the sender knows the secret.
    pub fn signed(self, key: &[u8]) -> Vec<u8> {
        let ready = self.with_length(24);
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key), &ready.0);
        ready.put(about::SIGNED, tag.as_ref()).finish()
    }
}

/// The secret for a server that wants to know a name and a password.
pub fn key(user: &str, realm: &str, password: &str) -> [u8; 16] {
    md5(format!("{user}:{realm}:{password}").as_bytes())
}

/// Too weak for anything else, but that is what these servers use.
fn md5(data: &[u8]) -> [u8; 16] {
    const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut state = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut all = data.to_vec();
    all.push(0x80);
    all.resize((all.len() + 8).next_multiple_of(64) - 8, 0);
    all.extend((data.len() as u64 * 8).to_le_bytes());
    for block in all.as_chunks::<64>().0 {
        let word = |i: usize| u32::from_le_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let part = (((i + 1) as f64).sin().abs() * 4_294_967_296.0) as u32;
            let sum = a.wrapping_add(f).wrapping_add(part).wrapping_add(word(g));
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(TURNS[i / 16][i % 4]));
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0; 16];
    out.as_chunks_mut::<4>().0.iter_mut().zip(state).for_each(|(o, s)| *o = s.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums() {
        let hex = |b: [u8; 16]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(md5(&[b'a'; 119])), "8a7bd0732ed6a28ce75f6dabc90e1613");
        assert_eq!(hex(key("user", "realm", "pass")), "8493fbc53ba582fb4c044c456bdc40eb");
    }

    #[test]
    fn there_and_back() {
        let id = new_id();
        for a in ["1.2.3.4:5678", "[2001:db8::7]:9"] {
            let a: SocketAddr = a.parse().expect("an address");
            let b = Draft::new(kind::SEND, id).address(about::PEER, a).put(about::DATA, b"hello").finish();
            let m = Message::parse(&b).expect("a message");
            assert_eq!((m.kind, m.id, m.address(about::PEER)), (kind::SEND, id, Some(a)));
            assert_eq!((m.get(about::DATA), m.mapped()), (Some(&b"hello"[..]), None));
        }
        let b = Draft::new(kind::ALLOCATE, id).put(about::USER, b"x").signed(b"key");
        assert_eq!(Message::parse(&b).and_then(|m| m.get(about::SIGNED)).map(<[u8]>::len), Some(20));
        for i in 0..b.len() {
            assert!(Message::parse(&b[..i]).is_none());
            let mut bad = b.clone();
            bad[i] ^= 0xFF;
            if let Some(m) = Message::parse(&bad) {
                let _ = (m.mapped(), m.error(), m.number(about::LIFETIME), m.address(about::USER));
            }
        }
    }
}
