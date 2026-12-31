//! Films that are locked: "Common Encryption" of MP4, and what WebM has. The
//! keys come from the page (`script/keys.js`).

use crate::fast::HashMap;
use aws_lc_rs::cipher::{
    AES_128, DecryptingKey, DecryptionContext, EncryptingKey, EncryptionContext, UnboundCipherKey,
};
use aws_lc_rs::iv::FixedLength;
use bytes::Bytes;
use std::ops::Range;

/// How samples of a track are locked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scheme {
    /// Blocks depend on those before (CBC); otherwise they are counted (CTR).
    pub chained: bool,
    /// So many blocks are locked, so many are not, and so on. All if there is a 0.
    pub pattern: (u8, u8),
    /// Each part begins with the same number again.
    pub fresh: bool,
}

/// What is needed to open one sample, except the key.
#[derive(Clone, Debug, PartialEq)]
pub struct Lock {
    /// The name of the key.
    pub key: Vec<u8>,
    pub scheme: Scheme,
    pub iv: [u8; 16],
    /// So many bytes are open, so many locked, and so on; if there are none
    /// everything is locked.
    pub parts: Vec<(u32, u32)>,
}

pub type Key = [u8; 16];

impl Lock {
    pub fn open(&self, key: &Key, data: &[u8]) -> Option<Bytes> {
        let mut out = data.to_vec();
        let whole = [(0, u32::try_from(data.len()).ok()?)];
        let parts = if self.parts.is_empty() { &whole[..] } else { &self.parts };
        let (mut at, mut locked) = (0usize, Vec::new());
        for (clear, size) in parts {
            let from = at.checked_add(*clear as usize)?;
            at = from.checked_add(*size as usize).filter(|n| *n <= data.len())?;
            self.scheme.pieces(from..at, &mut locked);
            if self.scheme.fresh {
                self.turn(key, &mut out, &locked)?;
                locked.clear();
            }
        }
        self.turn(key, &mut out, &locked)?;
        Some(out.into())
    }

    /// Opens these places, which belong together.
    fn turn(&self, key: &Key, data: &mut [u8], places: &[Range<usize>]) -> Option<()> {
        if places.is_empty() {
            return Some(());
        }
        if let [one] = places {
            return self.unlock(key, &mut data[one.clone()]);
        }
        let mut all: Vec<u8> = places.iter().flat_map(|p| &data[p.clone()]).copied().collect();
        self.unlock(key, &mut all)?;
        let mut rest = &all[..];
        for p in places {
            let (own, more) = rest.split_at(p.len());
            data[p.clone()].copy_from_slice(own);
            rest = more;
        }
        Some(())
    }

    fn unlock(&self, key: &Key, data: &mut [u8]) -> Option<()> {
        let key = UnboundCipherKey::new(&AES_128, key).ok()?;
        let iv = FixedLength::from(self.iv);
        if self.scheme.chained {
            DecryptingKey::cbc(key).ok()?.decrypt(data, DecryptionContext::Iv128(iv)).ok()?;
        } else {
            // Counting is the same in both directions.
            EncryptingKey::ctr(key).ok()?.less_safe_encrypt(data, EncryptionContext::Iv128(iv)).ok()?;
        }
        Some(())
    }
}

impl Scheme {
    /// Which bytes of a part are really locked.
    fn pieces(self, part: Range<usize>, out: &mut Vec<Range<usize>>) {
        let (on, off) = (usize::from(self.pattern.0) * 16, usize::from(self.pattern.1) * 16);
        let size = part.len();
        // Blocks that are not whole stay as they are, unless they are counted.
        let whole = size / 16 * 16;
        if on == 0 || off == 0 {
            let n = if self.chained { whole } else { size };
            out.extend((n > 0).then(|| part.start..part.start + n));
            return;
        }
        let mut at = 0;
        while at < whole {
            out.push(part.start + at..part.start + (at + on).min(whole));
            at += on + off;
        }
    }
}

/// The keys that a film has got, by their names.
pub type Keys = HashMap<Vec<u8>, Key>;

#[cfg(test)]
mod tests {
    use super::super::player::{Event, Player, Surface};
    use super::super::{Part, Reader, Sample};
    use super::*;
    use std::sync::{Arc, mpsc::channel};
    use std::time::Duration;

    fn file(name: &str) -> Vec<u8> {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/media/locked/");
        std::fs::read(format!("{folder}{name}")).expect("a file")
    }

    fn keys() -> Keys {
        let hex = |s: &str| -> Vec<u8> {
            (0..16).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).expect("a number")).collect()
        };
        let one = |name, key| (hex(name), hex(key).try_into().expect("a key"));
        Keys::from_iter([
            one("00112233445566778899aabbccddeeff", "0f0e0d0c0b0a09080706050403020100"),
            one("10112233445566778899aabbccddeeff", "1f0e0d0c0b0a09080706050403020100"),
        ])
    }

    /// All samples of a file that comes in pieces, and what it says about keys.
    fn read(b: &[u8]) -> (Vec<Sample>, Vec<(&'static str, Bytes)>) {
        let (mut reader, mut parts) = (Reader::detect(b), Vec::new());
        for piece in b.chunks(1000) {
            if reader.as_mut().is_none_or(|r| r.push(piece, &mut parts).is_err()) {
                break;
            }
        }
        let (mut samples, mut notes) = (Vec::new(), Vec::new());
        for p in parts {
            match p {
                Part::Sample(s) => samples.push(s),
                Part::Locked(kind, about) => notes.push((kind, about)),
                Part::Start { .. } => {}
            }
        }
        (samples, notes)
    }

    fn opened(s: &Sample) -> Option<Bytes> {
        match &s.lock {
            Some(l) => l.open(keys().get(&l.key)?, &s.data),
            None => Some(s.data.clone()),
        }
    }

    /// The files are from another program, which knows all ways.
    #[test]
    fn everything_opens() {
        for (name, plain, open) in [
            ("v-cenc.mp4", "v-open.mp4", 0),
            ("v-cbcs.mp4", "v-open.mp4", 0),
            ("v-cens.mp4", "v-open.mp4", 0),
            ("v-cbc1.mp4", "v-open.mp4", 0),
            ("lead.mp4", "v-open.mp4", 12),
            ("a-cenc.mp4", "a-open.mp4", 0),
            ("a-cbcs.mp4", "a-open.mp4", 0),
            ("v.webm", "v-open.webm", 12),
            ("a.webm", "a-open.webm", 0),
        ] {
            let ((locked, notes), (plain, none)) = (read(&file(name)), read(&file(plain)));
            assert_eq!((locked.len(), none.len()), (plain.len(), 0), "{name}");
            assert_eq!(locked.iter().filter(|s| s.lock.is_none()).count(), open, "{name}");
            let kind = if name.ends_with("webm") { "webm" } else { "cenc" };
            assert_eq!((notes.len(), notes[0].0), (1, kind), "{name}");
            // The smallest have nothing to lock.
            let differ = locked.iter().zip(&plain).filter(|(a, b)| a.data != b.data).count();
            assert!(differ + open >= plain.len() * 2 / 3, "{name} {differ}");
            for (a, b) in locked.iter().zip(&plain) {
                assert_eq!(opened(a).as_ref(), Some(&b.data), "{name} {}", a.pts);
                assert_eq!((a.pts, a.key), (b.pts, b.key), "{name}");
            }
        }
    }

    #[test]
    fn nonsense_opens_nothing() {
        let lock = |parts: &[(u32, u32)], chained, pattern| {
            let scheme = Scheme { chained, pattern, fresh: chained };
            Lock { key: vec![1], scheme, iv: [7; 16], parts: parts.to_vec() }.open(&[3; 16], &[5; 40])
        };
        for (chained, pattern) in [(false, (0, 0)), (true, (1, 9)), (true, (0, 0)), (false, (15, 1))] {
            assert_eq!(lock(&[(0, 41)], chained, pattern), None);
            assert_eq!(lock(&[(30, 5), (6, 0)], chained, pattern), None);
            assert_eq!(lock(&[(u32::MAX, u32::MAX), (u32::MAX, 1)], chained, pattern), None);
            assert_eq!(lock(&[(40, 0)], chained, pattern).as_deref(), Some(&[5; 40][..]));
            assert_eq!(lock(&[(0, 40)], chained, pattern).map(|d| d.len()), Some(40));
        }
        // Damaged files must not do more than be refused.
        for name in ["v-cenc.mp4", "a-cbcs.mp4", "lead.mp4", "v.webm"] {
            let good = file(name);
            let head = good.len().min(2500);
            for i in (0..head).step_by(7) {
                let mut bad = good.clone();
                bad[i] ^= 1 << (i % 8);
                bad.truncate(good.len() / 2);
                read(&bad).0.iter().for_each(|s| drop(opened(s)));
            }
        }
    }

    #[test]
    fn a_film_waits_for_its_key() {
        let (tell, events) = channel();
        let tell = std::sync::Mutex::new(tell);
        let tell = move |e| {
            let _ = tell.lock().expect("lock").send(e);
        };
        let surface = Arc::new(Surface::default());
        let p = Player::new((&super::super::sound::Mixer::new(None), 0), surface.clone(), tell, || {});
        let id = p.add_feed();
        p.append(id, &file("v-cbcs.mp4")).expect("it is read");
        p.play();
        let next = |until: Event| {
            let mut seen = Vec::new();
            while seen.last() != Some(&until) {
                seen.push(events.recv_timeout(Duration::from_secs(10)).expect("something happens"));
            }
            seen
        };
        let seen = next(Event::NeedsKey);
        assert!(seen.contains(&Event::Locked) && !seen.contains(&Event::Ready(3)) && !seen.contains(&Event::Ready(4)));
        std::thread::sleep(Duration::from_millis(150));
        assert!(surface.picture().is_none());
        assert!(p.snapshot().time < 50_000, "{}", p.snapshot().time);
        assert_eq!(p.take_notes().len(), 1);
        p.set_keys(Arc::new(keys()));
        p.finish(true);
        assert!(!next(Event::Ended).contains(&Event::Failed));
        assert!(surface.picture().is_some());
    }
}
