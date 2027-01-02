//! What differs between operating systems: starting a process that may do
//! almost nothing, and memory that two processes see.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
#[cfg(windows)]
mod dx;
#[cfg(windows)]
mod eyes;
#[cfg(windows)]
mod film;
#[cfg(windows)]
mod hearing;
#[cfg(windows)]
mod keys;
#[cfg(windows)]
mod place;
#[cfg(windows)]
mod reader;
#[cfg(windows)]
pub use reader::announce;
#[cfg(windows)]
mod voice;
#[cfg(all(windows, test))]
pub use voice::quiet_mouth;

mod bell;
pub mod notes;
pub use bell::{listen, ring};

use crate::capture::Camera;
use fastshark_engine::capture::{Eye, Why};
use fastshark_engine::media::Codec;
use fastshark_engine::passkey::{Proof, Wish};
use fastshark_engine::speech::Speech;
use std::io::{Read, Write};
use std::sync::Arc;

pub type Reader = Box<dyn Read + Send>;
pub type Writer = Box<dyn Write + Send>;

/// Whether processes of sites are kept from files, network and so on.
pub const CONFINES: bool = cfg!(windows);

/// Reads aloud with the voices of the system. Only Windows has them always.
pub fn speech() -> Option<Arc<dyn Speech>> {
    #[cfg(windows)]
    return Some(Arc::new(crate::speech::Voices::new(voice::mouth)));
    #[cfg(not(windows))]
    None
}

/// Cameras by what the system calls them, with their names.
pub fn cameras() -> Vec<(String, String)> {
    #[cfg(windows)]
    return eyes::cameras();
    #[cfg(not(windows))]
    Vec::new()
}

pub fn camera(device: Option<&str>, eye: &Eye) -> Result<Box<dyn Camera>, Why> {
    #[cfg(windows)]
    return eyes::camera(device, eye);
    #[cfg(not(windows))]
    {
        let _ = (device, eye);
        Err(Why::Missing)
    }
}

/// Windows with something to see, by their numbers, with their titles.
pub fn windows() -> Vec<(String, String)> {
    #[cfg(windows)]
    return eyes::windows();
    #[cfg(not(windows))]
    Vec::new()
}

/// One of them, as `eye.device` says.
pub fn window(eye: &Eye) -> Result<Box<dyn Camera>, Why> {
    #[cfg(windows)]
    return eyes::window(eye);
    #[cfg(not(windows))]
    {
        let _ = eye;
        Err(Why::Missing)
    }
}

/// What stops a question about a passkey.
pub type Stop = Box<dyn FnOnce() + Send>;

/// Whether the computer itself keeps passkeys and knows its user.
pub fn keeps_keys() -> bool {
    #[cfg(windows)]
    return keys::is_there();
    #[cfg(not(windows))]
    false
}

/// Asks the system for a passkey, which asks the user. Returns when that is
/// over. `stops` gets what ends it earlier.
pub fn use_key(w: &Wish, client: Vec<u8>, window: isize, stops: impl FnOnce(Stop)) -> Result<Proof, Why> {
    #[cfg(windows)]
    return keys::ask(w, client, window, stops);
    #[cfg(not(windows))]
    {
        let _ = (w, client, window, stops);
        Err(Why::Denied)
    }
}

/// Says where the computer is, each time it is asked; see `Event::Place`.
pub type Finder = Box<dyn FnMut() -> Result<String, Why>>;

pub fn finder(exact: bool) -> Result<Finder, Why> {
    #[cfg(windows)]
    return place::finder(exact);
    #[cfg(not(windows))]
    {
        let _ = exact;
        Err(Why::Missing)
    }
}

/// Tells what somebody says into the microphone, until `on` is not set any more.
pub fn understand(
    wish: &fastshark_engine::capture::Listen,
    on: &std::sync::atomic::AtomicBool,
    tell: &dyn Fn(crate::capture::Heard),
) -> Result<(), Why> {
    #[cfg(windows)]
    return hearing::listen(wish, on, tell);
    #[cfg(not(windows))]
    {
        let _ = (wish, on, tell);
        Err(Why::Unable)
    }
}

/// Everything that is on the screen.
pub fn screen(eye: &Eye) -> Result<Box<dyn Camera>, Why> {
    #[cfg(windows)]
    return eyes::screen(eye);
    #[cfg(not(windows))]
    {
        let _ = eye;
        Err(Why::Missing)
    }
}

/// The decoder of the graphics card, or with `soft` that of the system.
pub fn film_decoder(kind: Codec, size: (u32, u32), soft: bool) -> Result<Box<dyn crate::film::Backend>, String> {
    #[cfg(windows)]
    return film::open(kind, size, soft);
    #[cfg(not(windows))]
    {
        let _ = (kind, size, soft);
        Err("csak Windowson van".into())
    }
}

/// See `film::report`.
pub fn film_report(all: bool) -> Vec<String> {
    #[cfg(windows)]
    return film::report(all);
    #[cfg(not(windows))]
    {
        let _ = all;
        vec!["csak Windowson van".into()]
    }
}

/// The same the other way round. `how`: bits and pictures per second.
pub fn film_encoder(
    kind: Codec,
    size: (u32, u32),
    how: (u32, u32),
    soft: bool,
) -> Result<Box<dyn crate::film::Coding>, String> {
    #[cfg(windows)]
    return film::encoder(kind, size, how, soft);
    #[cfg(not(windows))]
    {
        let _ = (kind, size, how, soft);
        Err("csak Windowson van".into())
    }
}

/// What a process is started for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Site,
    /// Speaks with the graphics card for one site.
    Film,
    /// The same, but makes films. Drivers want to know more of the machine for
    /// that, so there are weaker walls as well; it only ever sees pictures
    /// without any form. 0 is as strong as the others, 3 is only there to
    /// look for mistakes.
    Maker(u8),
    /// Draws with the graphics card for one site. The walls are as for the
    /// makers.
    Gpu(u8),
}

impl Role {
    /// The first argument of the program then.
    pub const fn argument(self) -> &'static str {
        match self {
            Role::Site => "--site-process",
            Role::Film | Role::Maker(_) => "--film-process",
            Role::Gpu(_) => "--gpu-process",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{memory_of, release_memory, save_memory};
    use std::sync::{Mutex, PoisonError};

    /// Only one of them may take memory at a time.
    static ALONE: Mutex<()> = Mutex::new(());

    /// What is set aside but was never touched is not in use.
    #[test]
    fn only_used_memory_counts() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        const SIZE: usize = 256 << 20;
        let now = || memory_of(std::process::id()).expect("measured");
        let before = now();
        let mut large = vec![0u8; SIZE];
        assert!(now() < before + SIZE / 2);
        large.iter_mut().step_by(4096).for_each(|b| *b = 1);
        assert!(now() > before + SIZE * 3 / 4);
        assert_eq!(std::hint::black_box(&large)[4096], 1);
    }

    /// Pages leave many blocks behind, and here and there one stays.
    #[test]
    fn free_memory_goes_back() {
        let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        save_memory();
        fastshark_engine::media::blocks::save_memory();
        let now = || memory_of(std::process::id()).expect("measured") >> 20;
        for (kind, sizes, one_of) in
            [("small", 16..1000, 10_000), ("medium", 1100..16_000, 100), ("large", 20_000..200_000, 50)]
        {
            let before = now();
            let size = |i: usize| sizes.start + i.wrapping_mul(7919) % sizes.len();
            let mut all = Vec::new();
            let mut bytes = 0;
            while bytes < 100 << 20 {
                all.push(vec![1u8; size(all.len())]);
                bytes += all[all.len() - 1].len();
            }
            let most = now();
            let left: Vec<_> = all.into_iter().step_by(one_of).collect();
            fastshark_engine::media::blocks::tidy();
            release_memory();
            let after = now();
            println!("{kind}: {before} MB, {most} MB, then {after} MB");
            // Other tests take and give back some at the same time.
            assert!(most > after + 60, "{kind}: {before} MB, {most} MB, then {after} MB");
            assert_eq!(left[0][0], 1);
        }
    }
}
