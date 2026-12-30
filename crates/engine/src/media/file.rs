//! Films that are one file on the net. Only the part around the place that is
//! played is fetched, piece by piece.

use super::mp4::Place;
use super::player::{Event, Filler};
use super::{Part, Reader};
use bytes::Bytes;
use std::time::Duration;

/// Bytes fetched at once, at first and later.
const FIRST: u64 = 256 << 10;
const PIECE: u64 = 1 << 20;
/// Enough to have a whole page of an Ogg file in it.
const LAST: u64 = 128 << 10;
/// So much is fetched ahead, in time and in bytes.
const AHEAD: i64 = 30_000_000;
const BEHIND: i64 = 15_000_000;

/// Part of a file, and how long the whole is if that is known.
pub struct Piece {
    pub bytes: Bytes,
    /// The server sent everything instead of the part.
    pub whole: bool,
    pub total: Option<u64>,
}

/// Fetches bytes from a place on.
pub type Fetch = Box<dyn Fn(u64, u64) -> Option<Piece> + Send>;

/// A file of which parts can be had.
struct Source {
    fetch: Fetch,
    total: Option<u64>,
    /// All of it, when it came at once.
    whole: Option<Bytes>,
}

impl Source {
    fn get(&mut self, from: u64, length: u64) -> Option<Bytes> {
        self.get_patiently(from, length, 4)
    }

    fn get_patiently(&mut self, from: u64, length: u64, tries: u32) -> Option<Bytes> {
        if let Some(w) = &self.whole {
            let from = (from as usize).min(w.len());
            return Some(w.slice(from..(from + length as usize).min(w.len())));
        }
        if self.total.is_some_and(|t| from >= t) {
            return Some(Bytes::new());
        }
        // A net that fails once may work again.
        let (mut wait, mut errors) = (500, 0);
        let mut out = Vec::new();
        while errors < tries {
            let have = out.len() as u64;
            let Some(p) = (self.fetch)(from + have, length - have) else {
                errors += 1;
                if errors < tries {
                    std::thread::sleep(Duration::from_millis(wait));
                    wait *= 2;
                }
                continue;
            };
            self.total = p.total.or(self.total);
            if p.whole {
                self.total = Some(p.bytes.len() as u64);
                self.whole = Some(p.bytes);
                return self.get(from, length);
            }
            // Servers may send less than was asked for.
            let end = p.bytes.is_empty() || self.total.is_some_and(|t| from + have + p.bytes.len() as u64 >= t);
            if out.is_empty() && (end || p.bytes.len() as u64 >= length) {
                return Some(p.bytes);
            }
            out.extend_from_slice(&p.bytes);
            if end || out.len() as u64 >= length {
                return Some(out.into());
            }
        }
        None
    }

    fn size(&self) -> u64 {
        self.total.unwrap_or(u64::MAX)
    }
}

/// Fills a player until nobody plays the film any more.
pub fn load(player: &Filler, fetch: Fetch) {
    let mut source = Source { fetch, total: None, whole: None };
    if run(player, &mut source).is_none() {
        player.tell(Event::Failed);
    }
}

fn run(player: &Filler, source: &mut Source) -> Option<()> {
    let first = source.get_patiently(0, FIRST, 1)?;
    let mut reader = Reader::detect(&first)?;
    let Some(feed) = player.add_feed() else { return Some(()) };
    if let Reader::Mp4(r) = &mut reader {
        r.list_only = true;
    }
    if let Reader::Music(r) = &mut reader {
        r.set_size(source.total);
    }
    let mut parts = Vec::new();
    reader.push(&first, &mut parts).ok()?;
    let mut at = first.len() as u64;
    // The description may be at the very end.
    while !parts.iter().any(|p| matches!(p, Part::Start { .. })) {
        if let Reader::Mp4(r) = &mut reader
            && r.wants() > at
        {
            at = r.wants();
            r.jump(at);
        }
        let b = source.get(at, PIECE)?;
        if b.is_empty() {
            return None;
        }
        at += b.len() as u64;
        reader.push(&b, &mut parts).ok()?;
    }
    let length = parts.iter().find_map(|p| if let Part::Start { duration, .. } = p { *duration } else { None });
    let length = length.or_else(|| length_at_end(source, &reader));
    if let Some(Part::Start { duration, .. }) = parts.iter_mut().find(|p| matches!(p, Part::Start { .. })) {
        *duration = length;
    }
    let index = if let Reader::Mp4(r) = &mut reader { r.take_index() } else { Vec::new() };
    if player.add(feed, parts).is_none() {
        return Some(());
    }
    if index.is_empty() {
        stream(player, source, reader, feed, at, length)
    } else {
        listed(player, source, feed, index)
    }
}

/// Some files only say at their end how long they are.
fn length_at_end(source: &mut Source, reader: &Reader) -> Option<i64> {
    let Reader::Music(r) = reader else { return None };
    r.length_at_end(None)?;
    let end = source.get(source.total?.saturating_sub(LAST), LAST)?;
    r.length_at_end(Some(&end))
}

/// How far to go, or `None` when nobody plays any more: the time to load from,
/// and whether that is somewhere else than before.
fn wait_for_need(player: &Filler, loaded: Option<i64>) -> Option<(i64, bool)> {
    loop {
        let (now, end, _) = player.need()?;
        match end {
            None => {
                // Not there: unless it is about to arrive, go there.
                let near = loaded.is_some_and(|l| now >= l - 200_000 && now < l + 2_000_000);
                return Some((now, !near));
            }
            Some(e) if e - now < AHEAD => return Some((e, false)),
            _ => {
                player.forget(now - BEHIND, false);
                player.rest(Duration::from_millis(500));
            }
        }
    }
}

/// A file whose beginning lists all samples.
fn listed(player: &Filler, source: &mut Source, feed: u64, index: Vec<Place>) -> Option<()> {
    // The next sample to fetch, in the order of time.
    let mut next = 0;
    let mut loaded = None;
    loop {
        if next >= index.len() {
            player.finish(true);
            player.tell(Event::Loaded(true));
            // Only a jump back can need something.
            loop {
                let Some((_, end, _)) = player.need() else { return Some(()) };
                if end.is_none() {
                    break;
                }
                player.rest(Duration::from_millis(500));
            }
        }
        let Some((time, elsewhere)) = wait_for_need(player, loaded) else { return Some(()) };
        if elsewhere || next >= index.len() {
            player.finish(false);
            player.forget(0, true);
            // From the last key of each track before that moment.
            let mut tracks: Vec<u32> = index.iter().map(|p| p.track).collect();
            tracks.sort_unstable();
            tracks.dedup();
            let start = |t: &u32| {
                let own = index.iter().enumerate().filter(|(_, p)| p.track == *t);
                own.take_while(|(_, p)| p.dts <= time).filter(|(_, p)| p.key && p.pts <= time).last().map(|(i, _)| i)
            };
            next = tracks.iter().map(|t| start(t).unwrap_or(0)).min().unwrap_or(0);
        }
        // Neighbours in time are mostly neighbours in the file.
        let mut group: Vec<&Place> = Vec::new();
        let (mut low, mut high, mut bytes) = (u64::MAX, 0, 0);
        for p in &index[next..] {
            let (l, h) = (low.min(p.at), high.max(p.at + u64::from(p.size)));
            bytes += u64::from(p.size);
            if !group.is_empty() && (h - l > 2 * bytes + PIECE || h - l > 2 * PIECE) {
                break;
            }
            (low, high) = (l, h);
            group.push(p);
            if bytes > PIECE {
                break;
            }
        }
        let data = source.get(low, high - low)?;
        let mut parts = Vec::with_capacity(group.len());
        for p in &group {
            let from = (p.at - low) as usize;
            // The file may be shorter than it says.
            let Some(d) = data.get(from..from + p.size as usize) else { continue };
            parts.push(Part::Sample((*p).clone().with(data.slice_ref(d))));
        }
        next += group.len();
        loaded = index.get(next).map(|p| p.dts);
        if player.add(feed, parts).is_none() {
            return Some(());
        }
        player.tell(Event::Loaded(false));
    }
}

/// Where a new part of a file in fragments begins.
fn border(b: &[u8], reader: &Reader) -> Option<usize> {
    match reader {
        Reader::Webm(_) => b.windows(4).position(|w| w == [0x1F, 0x43, 0xB6, 0x75]),
        Reader::Mp4(_) => b.windows(4).position(|w| w == b"moof").and_then(|i| i.checked_sub(4)),
        // Finds it itself.
        Reader::Music(_) => Some(0),
    }
}

/// A file that has to be read in order.
fn stream(
    player: &Filler,
    source: &mut Source,
    mut reader: Reader,
    feed: u64,
    mut at: u64,
    length: Option<i64>,
) -> Option<()> {
    let is_music = matches!(reader, Reader::Music(_));
    // Where to go on reading until, because a jump landed too early.
    let mut target = None;
    let mut loaded = Some(0);
    let mut done = false;
    loop {
        let need = if done {
            loop {
                let Some((now, end, _)) = player.need() else { return Some(()) };
                if end.is_none() {
                    break Some((now, true));
                }
                player.rest(Duration::from_millis(500));
            }
        } else if let Some(t) = target.filter(|t| loaded.is_none_or(|l| l < *t)) {
            player.need().map(|_| (t, false))
        } else {
            target = None;
            wait_for_need(player, loaded)
        };
        let Some((time, elsewhere)) = need else { return Some(()) };
        if elsewhere && (time > 2_000_000 || done || loaded.is_none_or(|l| l > 2_000_000)) {
            player.finish(false);
            player.forget(0, true);
            // Guess the place from the time, and go back until it is before it.
            let share = length.map_or(0.0, |l| time as f64 / l.max(1) as f64).clamp(0.0, 1.0);
            let mut guess = (source.size().min(1 << 40) as f64 * share) as u64;
            // Sound takes much less room than pictures.
            let step = if is_music { PIECE / 16 } else { PIECE };
            guess = guess.saturating_sub(step);
            let mut tries = 0;
            loop {
                tries += 1;
                let b = source.get(guess, PIECE)?;
                let Some(i) = border(&b, &reader) else {
                    if guess == 0 {
                        return None;
                    }
                    guess = guess.saturating_sub(PIECE / 2);
                    continue;
                };
                at = guess + i as u64;
                match &mut reader {
                    Reader::Mp4(r) => r.jump(at),
                    Reader::Music(r) => r.jump(at),
                    r => r.reset(),
                }
                let mut parts = Vec::new();
                reader.push(&b[i..], &mut parts).ok()?;
                at += (b.len() - i) as u64;
                let times = |p: &Part| if let Part::Sample(s) = p { Some(s.pts) } else { None };
                let first = parts.iter().find_map(times);
                if guess > 0 && first.is_none_or(|f| f > time) {
                    guess = guess.saturating_sub(2 * step * tries);
                    continue;
                }
                let last = parts.iter().rev().find_map(times);
                // Much too early: as much further as this piece was long.
                if let (Some(f), Some(l)) = (first, last)
                    && l + 5_000_000 < time
                    && l > f
                    && tries < 8
                {
                    let more = (b.len() as f64 * (time - l) as f64 / (l - f) as f64) as u64;
                    let next = (guess + PIECE).saturating_add(more).saturating_sub(step);
                    if next > guess && next < source.size() {
                        guess = next;
                        continue;
                    }
                }
                (loaded, target) = (last, Some(time));
                player.add(feed, parts)?;
                break;
            }
        }
        let b = source.get(at, PIECE)?;
        at += b.len() as u64;
        let mut parts = Vec::new();
        // Garbage at the end of a file is its end.
        let ok = reader.push(&b, &mut parts).is_ok();
        for p in &parts {
            if let Part::Sample(s) = p {
                loaded = Some(s.pts + s.duration);
            }
        }
        if player.add(feed, parts).is_none() {
            return Some(());
        }
        done = b.is_empty() || !ok || at >= source.size();
        if done {
            if let Reader::Music(r) = &mut reader {
                let mut parts = Vec::new();
                r.finish(&mut parts);
                player.add(feed, parts)?;
            }
            player.finish(true);
        }
        player.tell(Event::Loaded(done));
    }
}

#[cfg(test)]
mod tests {
    use super::super::player::{Player, Surface};
    use super::super::sound::Mixer;
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    fn play(file: &'static [u8], ranges: bool) -> (Player, Receiver<Event>, Arc<Surface>) {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let surface = Arc::new(Surface::default());
        let tell = move |e| {
            let _ = tx.lock().expect("lock").send(e);
        };
        let p = Player::new((&Mixer::new(None), 0), surface.clone(), tell, || {});
        let filler = p.filler();
        let fetch = move |from: u64, length: u64| {
            let from = if ranges { (from as usize).min(file.len()) } else { 0 };
            let to = if ranges { (from + length.min(9000) as usize).min(file.len()) } else { file.len() };
            Some(Piece { bytes: file[from..to].into(), whole: !ranges, total: Some(file.len() as u64) })
        };
        std::thread::spawn(move || load(&filler, Box::new(fetch)));
        (p, rx, surface)
    }

    fn until(rx: &Receiver<Event>, want: impl Fn(&Event) -> bool) -> Vec<Event> {
        let (mut all, start) = (Vec::new(), Instant::now());
        while start.elapsed() < Duration::from_secs(8) {
            if let Ok(e) = rx.recv_timeout(Duration::from_secs(1)) {
                all.push(e);
                if want(&e) {
                    return all;
                }
            }
        }
        panic!("{all:?}");
    }

    const FILES: [&[u8]; 8] = [
        include_bytes!("../../tests/media/frag.mp4"),
        include_bytes!("../../tests/media/whole.mp4"),
        include_bytes!("../../tests/media/clip.webm"),
        include_bytes!("../../tests/media/av1.mp4"),
        // Only sound from here on.
        include_bytes!("../../tests/media/clip.mp3"),
        include_bytes!("../../tests/media/clip.aac"),
        include_bytes!("../../tests/media/clip.flac"),
        include_bytes!("../../tests/media/vorbis.ogg"),
    ];

    #[test]
    fn films_play_in_time_to_the_end() {
        let mut all = Vec::new();
        for (i, file) in FILES.into_iter().enumerate() {
            for ranges in [true, false] {
                all.push(std::thread::spawn(move || {
                    let (p, rx, surface) = play(file, ranges);
                    until(&rx, |e| *e == Event::Ready(4));
                    assert!(surface.picture().is_none_or(|p| p.width == 160));
                    let start = Instant::now();
                    p.set_speed(2.0);
                    p.play();
                    until(&rx, |e| *e == Event::Ended);
                    let took = start.elapsed().as_secs_f64();
                    let s = p.snapshot();
                    assert!((0.8..1.7).contains(&took), "{took}");
                    if i > 3 {
                        return assert!(s.ended && p.buffered(None).len() == 1, "{i} {s:?}");
                    }
                    assert!(s.ended && s.shown + s.dropped >= 45 && s.shown > 25, "{ranges} {s:?} {took}");
                    assert_eq!(surface.picture().map(|p| (p.width, p.height)), Some((160, 90)));
                }));
            }
        }
        all.into_iter().for_each(|t| t.join().expect("played"));
    }

    /// Pages choose a smaller film if too many are left out.
    #[test]
    fn pictures_that_were_left_out_are_counted() {
        for file in &FILES[..4] {
            let (p, rx, _) = play(file, true);
            until(&rx, |e| *e == Event::Loaded(true));
            p.set_speed(16.0);
            p.play();
            until(&rx, |e| *e == Event::Ended);
            let s = p.snapshot();
            assert!(s.shown + s.dropped >= 48, "{s:?}");
        }
    }

    #[test]
    fn jumping() {
        for (i, file) in FILES.into_iter().enumerate() {
            let (p, rx, _) = play(file, true);
            until(&rx, |e| *e == Event::Ready(4));
            for to in [1_500_000, 200_000, 1_000_000] {
                p.seek(to);
                until(&rx, |e| *e == Event::Seeked);
                assert_eq!(p.snapshot().time, to, "{i} {:?} {:?}", p.snapshot(), p.buffered(None));
            }
            p.play();
            std::thread::sleep(Duration::from_millis(400));
            p.pause();
            let t = p.snapshot().time;
            assert!((1_150_000..1_700_000).contains(&t), "{t}");
        }
    }
}
