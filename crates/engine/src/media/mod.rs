//! Video and sound: files are taken apart ([`mp4`], [`webm`]), kept in pieces
//! ([`track`]), decoded ([`codec`]) and shown in time ([`player`]).
//!
//! All times are whole microseconds.

pub mod blocks;
pub mod codec;
pub mod draw;
pub mod encode;
pub mod file;
pub mod graph;
pub mod h265;
pub mod hard;
pub mod hdr;
pub mod locks;
pub mod mp4;
pub mod music;
pub mod player;
pub mod sound;
pub mod still;
pub mod track;
pub mod webm;

use bytes::Bytes;
use locks::Lock;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
    Vp8,
    Vp9,
    Av1,
    Aac,
    Opus,
    Mp3,
    Flac,
    Vorbis,
    Pcm,
}

impl Codec {
    pub fn is_video(self) -> bool {
        matches!(self, Codec::H264 | Codec::H265 | Codec::Vp8 | Codec::Vp9 | Codec::Av1)
    }
}

/// How numbers of a picture become colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Colors {
    /// `matrix_coefficients` as all standards number them; 2 is unknown.
    pub matrix: Option<u8>,
    /// `transfer_characteristics`: 16 and 18 are much brighter than a page.
    pub transfer: Option<u8>,
    /// Black is 0 and not 16.
    pub full: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub id: u64,
    pub codec: Codec,
    /// What the decoder has to know before the first sample.
    pub setup: Bytes,
    /// Size in the file; for sound rate and channels.
    pub size: (u32, u32),
    /// Size on the page, if pixels are not square.
    pub shown: (u32, u32),
    pub colors: Colors,
}

/// A picture, or a short piece of sound.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub track: u64,
    /// When it is decoded.
    pub dts: i64,
    /// When it is shown.
    pub pts: i64,
    pub duration: i64,
    /// Can be decoded without those before it.
    pub key: bool,
    pub data: Bytes,
    /// Needs a key first.
    pub lock: Option<Arc<Lock>>,
}

/// What comes out of a file while it is read.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// The beginning: all tracks that can be played, and the length if it says so.
    Start {
        tracks: Vec<Track>,
        duration: Option<i64>,
    },
    Sample(Sample),
    /// Something is locked. For the page: which kind of note that is, and what
    /// the file says about the keys.
    Locked(&'static str, Bytes),
}

/// The bytes make no sense, or nothing here can play them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broken;

fn micros(t: i64, scale: u32) -> i64 {
    (i128::from(t) * 1_000_000 / i128::from(scale.max(1))).clamp(i64::MIN.into(), i64::MAX.into()) as i64
}

/// A file of either kind that arrives in pieces.
pub enum Reader {
    Mp4(mp4::Reader),
    Webm(webm::Reader),
    Music(music::Reader),
}

impl Reader {
    /// Tells by the first bytes what it is.
    pub fn detect(first: &[u8]) -> Option<Reader> {
        match first {
            [0x1A, 0x45, 0xDF, 0xA3, ..] => Some(Reader::Webm(Default::default())),
            [_, _, _, _, b'f', b't', b'y', b'p', ..] => Some(Reader::Mp4(Default::default())),
            _ => music::Reader::detect(first).map(Reader::Music),
        }
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Part>) -> Result<(), Broken> {
        match self {
            Reader::Mp4(r) => r.push(bytes, out),
            Reader::Webm(r) => r.push(bytes, out),
            Reader::Music(r) => r.push(bytes, out),
        }
    }

    /// The next piece has nothing to do with the last one.
    pub fn reset(&mut self) {
        match self {
            Reader::Mp4(r) => r.reset(),
            Reader::Webm(r) => r.reset(),
            Reader::Music(r) => r.jump(0),
        }
    }
}
