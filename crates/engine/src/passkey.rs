//! Passkeys: what a page may ask for, and what comes back. The keys are with
//! Windows or in a stick, and only the browser asks for them.

use crate::crypto::{Arg, call, seal_public};
use url::Url;

/// A key that the page knows, and how it can be reached: see [`WAYS`].
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub id: Vec<u8>,
    pub ways: u32,
}

/// A new key.
#[derive(Clone, Debug, PartialEq)]
pub struct New {
    pub site: String,
    pub user: Vec<u8>,
    pub name: String,
    pub shown: String,
    /// Kinds of keys by their COSE numbers, the best one first.
    pub kinds: Vec<i32>,
    /// Whether it has to be found without its number: 0 no, 1 rather, 2 yes.
    pub kept: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wish {
    /// The domain that the key is for.
    pub domain: String,
    pub challenge: Vec<u8>,
    /// In milliseconds.
    pub patience: u32,
    /// 0 anywhere, 1 in this computer, 2 not in it.
    pub place: u8,
    /// Whether it has to be sure who the user is: 0 no, 1 rather, 2 yes.
    pub sure: u8,
    /// Those that will do, or for a new one those that must not be there yet.
    pub known: Vec<Known>,
    pub new: Option<New>,
}

/// What proves it. Everything here is for the page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proof {
    pub id: Vec<u8>,
    pub client: Vec<u8>,
    pub data: Vec<u8>,
    /// The signature. Empty for a new key.
    pub signature: Vec<u8>,
    pub user: Option<Vec<u8>>,
    pub ways: u32,
    pub kept: Option<bool>,
}

/// The ways to reach a key, as bits from the lowest one on.
pub const WAYS: [&str; 7] = ["usb", "nfc", "ble", "", "internal", "hybrid", "smart-card"];
pub const INSIDE: u32 = 16;

/// Whether a page may ask for keys of this domain: its own one, or one above
/// that is not shared with others.
pub fn belongs(page: &Url, domain: &str) -> bool {
    let Some(url::Host::Domain(host)) = page.host() else { return false };
    let is_local = host == "localhost" || host.ends_with(".localhost");
    let above = |h: &str| h.strip_suffix(domain).is_some_and(|h| h.ends_with('.'));
    (page.scheme() == "https" || page.scheme() == "http" && is_local)
        && (host == domain || !domain.is_empty() && above(host) && psl::suffix_str(domain) != Some(domain))
}

impl Wish {
    /// Whether nothing in it is too much. The process of a site may say anything.
    pub fn is_sane(&self) -> bool {
        let new = self.new.as_ref().is_none_or(|n| {
            n.user.len() <= 64
                && !n.kinds.is_empty()
                && n.kinds.len() <= 64
                && [&n.site, &n.name, &n.shown].iter().all(|t| t.len() <= 4096 && !t.contains('\0'))
        });
        let known = self.known.len() <= 256 && self.known.iter().all(|k| (1..=1023).contains(&k.id.len()));
        new && known && self.challenge.len() <= 1 << 16 && self.domain.len() <= 253 && !self.domain.contains('\0')
    }

    /// What the signature is about. Only the browser may write this, because
    /// it says where the user is.
    pub fn client(&self, origin: &str) -> Vec<u8> {
        let kind = if self.new.is_some() { "create" } else { "get" };
        let challenge = crate::net::encode_base64(&self.challenge).replace('+', "-").replace('/', "_");
        let challenge = challenge.trim_end_matches('=');
        format!(r#"{{"type":"webauthn.{kind}","challenge":"{challenge}","origin":"{origin}","crossOrigin":false}}"#)
            .into_bytes()
    }
}

/// The start of something in CBOR: its kind and a number.
fn head(kind: u8, n: usize) -> Vec<u8> {
    let kind = kind << 5;
    match n {
        0..24 => vec![kind | n as u8],
        24..256 => vec![kind | 24, n as u8],
        256..65536 => [&[kind | 25], &(n as u16).to_be_bytes()[..]].concat(),
        _ => [&[kind | 26], &(n as u32).to_be_bytes()[..]].concat(),
    }
}

/// The data of a new key without a word about the device it is in, which would
/// help to recognize the user.
pub fn attested(data: &[u8]) -> Vec<u8> {
    [b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData", &head(2, data.len())[..], data].concat()
}

/// Reads the head of something in CBOR. Only what keys consist of.
fn next(b: &mut &[u8]) -> Option<(u8, usize)> {
    let (first, rest) = b.split_first()?;
    let long = match first & 31 {
        n @ 0..24 => {
            *b = rest;
            return Some((first >> 5, n.into()));
        }
        24 => 1,
        25 => 2,
        26 => 4,
        _ => return None,
    };
    let (n, rest) = rest.split_at_checked(long)?;
    *b = rest;
    Some((first >> 5, n.iter().fold(0, |n, b| n << 8 | usize::from(*b))))
}

/// The kind of the key in the data of a new one, and the key in the usual
/// form, if we know that kind.
pub fn public(data: &[u8]) -> Option<(i32, Option<Vec<u8>>)> {
    // The domain, some flags and a counter, then the model of the device and
    // how long the number of the key is.
    let has_key = data.get(32)? & 0x40 != 0;
    let long = usize::from(u16::from_be_bytes(*data.get(53..)?.first_chunk()?));
    let mut b = data.get(55 + long..).filter(|_| has_key)?;
    let (5, count) = next(&mut b)? else { return None };
    let (mut kind, mut curve) = (0, 0);
    let mut parts: [&[u8]; 3] = [&[]; 3];
    for _ in 0..count.min(16) {
        let number = |(kind, n): (u8, usize)| match kind {
            0 => i32::try_from(n).ok(),
            1 => Some(-1 - i32::try_from(n).ok()?),
            _ => None,
        };
        let key = number(next(&mut b)?)?;
        let value = next(&mut b)?;
        if value.0 == 2 {
            let (v, rest) = b.split_at_checked(value.1)?;
            b = rest;
            if let -3..=-1 = key {
                parts[(-1 - key) as usize] = v;
            }
        } else {
            match key {
                3 => kind = number(value)?,
                -1 => curve = number(value)?,
                _ => {}
            }
        }
    }
    let [n, x, y] = parts;
    let seal = |kind: &str, key: Vec<u8>| seal_public(kind, &key).ok();
    let sealed = match (kind, curve) {
        (-7, 1) => seal("P-256", [&[4], x, y].concat()),
        (-35, 2) => seal("P-384", [&[4], x, y].concat()),
        (-36, 3) => seal("P-521", [&[4], x, y].concat()),
        (-8, 6) => seal("Ed25519", x.to_vec()),
        (-257, _) => {
            let join = call("rsa-join", [n, x].map(|p| Arg::Bytes(p.to_vec())).into());
            join.ok().and_then(|k| seal("RSA", k.into_iter().next()?))
        }
        _ => None,
    };
    Some((kind, sealed))
}

/// An authenticator without a user, for tests. Its keys are gone with the
/// browser.
#[derive(Default)]
pub struct Pretended(Vec<Kept>);

struct Kept {
    domain: String,
    id: Vec<u8>,
    user: Vec<u8>,
    key: Vec<u8>,
}

impl Pretended {
    /// `None`: it has no such key. For a new one: it is there already.
    pub fn act(&mut self, w: &Wish, client: Vec<u8>) -> Option<Proof> {
        let step = |what: &str, args: Vec<Arg>| call(what, args).ok();
        let one = |what: &str, args: Vec<Arg>| step(what, args)?.into_iter().next();
        let sha = |b: &[u8]| one("digest", vec![Arg::Text("SHA-256".into()), Arg::Bytes(b.to_vec())]);
        let is_known = |k: &Kept| k.domain == w.domain && w.known.iter().any(|i| i.id == k.id);
        let start = |flags: u8| Some([&sha(w.domain.as_bytes())?[..], &[flags], &[0, 0, 0, 1]].concat());
        if let Some(new) = &w.new {
            if !new.kinds.contains(&-7) || self.0.iter().any(is_known) {
                return None;
            }
            let [key, point]: [Vec<u8>; 2] = step("curve-make", vec![Arg::Text("P-256".into())])?.try_into().ok()?;
            let id = sha(&point)?[..16].to_vec();
            let (x, y) = point.get(1..)?.split_at_checked(32)?;
            let mut data = start(0x45)?;
            data.extend([0; 16].iter().chain(&(id.len() as u16).to_be_bytes()).chain(&id));
            data.extend(b"\xa5\x01\x02\x03\x26\x20\x01\x21\x58\x20");
            data.extend(x.iter().chain(b"\x22\x58\x20").chain(y));
            self.0.push(Kept { domain: w.domain.clone(), id: id.clone(), user: new.user.clone(), key });
            return Some(Proof { id, client, data, ways: INSIDE, kept: Some(true), ..Default::default() });
        }
        let k = self.0.iter().rev().find(|k| k.domain == w.domain && w.known.is_empty() || is_known(k))?;
        let data = start(5)?;
        let about = [&data[..], &sha(&client)?].concat();
        let texts = ["P-256", "SHA-256"].map(|t| Arg::Text(t.into()));
        let raw = one("curve-sign", texts.into_iter().chain([k.key.clone(), about].map(Arg::Bytes)).collect())?;
        let (r, s) = raw.split_at_checked(32)?;
        let signature = crate::crypto::item(0x30, &[crate::crypto::integer(r), crate::crypto::integer(s)].concat());
        let user = Some(k.user.clone());
        Some(Proof { id: k.id.clone(), client, data, signature, user, ways: INSIDE, kept: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_keys() {
        let may = |page: &str, domain: &str| belongs(&Url::parse(page).expect("address"), domain);
        assert!(may("https://example.com/", "example.com"));
        assert!(may("https://a.b.example.com:8443/", "example.com"));
        assert!(may("https://a.b.example.com/", "b.example.com"));
        assert!(may("http://localhost:1/", "localhost"));
        assert!(may("https://me.github.io/", "me.github.io"));
        for (page, domain) in [
            ("https://example.com/", "a.example.com"),
            ("https://example.com/", "ample.com"),
            ("https://example.com/", "com"),
            ("https://example.com/", ""),
            ("https://example.com/", ".com"),
            ("https://example.co.uk/", "co.uk"),
            ("https://me.github.io/", "github.io"),
            ("http://example.com/", "example.com"),
            ("https://127.0.0.1/", "127.0.0.1"),
            ("https://127.0.0.1/", "0.0.1"),
            ("https://[::1]/", "[::1]"),
            ("file:///a", ""),
        ] {
            assert!(!may(page, domain), "{page} {domain}");
        }
    }

    fn wish(new: bool) -> Wish {
        let new = new.then(|| New {
            site: "s".into(),
            user: vec![7],
            name: "n".into(),
            shown: "d".into(),
            kinds: vec![-7],
            kept: 2,
        });
        let known = Vec::new();
        Wish { domain: "localhost".into(), challenge: vec![1, 2, 255], patience: 1, place: 0, sure: 1, known, new }
    }

    #[test]
    fn made_and_used() {
        let (mut all, mut w) = (Pretended::default(), wish(true));
        let client = w.client("http://localhost:1");
        let told = r#"{"type":"webauthn.create","challenge":"AQL_","origin":"http://localhost:1","crossOrigin":false}"#;
        assert_eq!(String::from_utf8_lossy(&client), told);
        let made = all.act(&w, client).expect("made");
        let (kind, key) = public(&made.data).expect("a key");
        let key = key.expect("a known kind");
        assert_eq!((kind, key.len()), (-7, 91));
        assert_eq!(attested(&made.data)[..30], *b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58\x94");
        w.known = vec![Known { id: made.id.clone(), ways: 0 }];
        assert!(all.act(&w, Vec::new()).is_none(), "it is there already");
        let used = all.act(&wish(false), b"client".to_vec()).expect("used");
        assert_eq!((used.id, used.user), (made.id, Some(vec![7])));
        let other = Wish { domain: "example.com".into(), ..wish(false) };
        assert!(all.act(&other, Vec::new()).is_none(), "keys of others");
        // Whatever is cut off or changed, nothing may go wrong.
        for i in 0..made.data.len() {
            let _ = public(&made.data[..i]);
            for v in [0, 0x5b, 0x5f, 0x9a, 0xff] {
                let mut b = made.data.clone();
                b[i] = v;
                let _ = public(&b);
            }
        }
    }

    #[test]
    fn too_much() {
        assert!(wish(true).is_sane() && wish(false).is_sane());
        let with = |f: fn(&mut Wish)| {
            let mut w = wish(true);
            f(&mut w);
            w.is_sane()
        };
        assert!(!with(|w| w.known.push(Known { id: vec![0; 1024], ways: 0 })));
        assert!(!with(|w| w.known.push(Known { id: vec![], ways: 0 })));
        assert!(!with(|w| w.domain = "a\0b".into()));
        assert!(!with(|w| w.new.as_mut().expect("new").user = vec![0; 65]));
        assert!(!with(|w| w.new.as_mut().expect("new").kinds.clear()));
        assert!(!with(|w| w.new.as_mut().expect("new").name = "\0".into()));
    }
}
