//! Microphones, cameras, the screen, passkeys, and where the computer is. A
//! page only gets what the user has allowed, and somebody else opens the
//! devices.

use crate::media::sound::Frame;
use crate::passkey::{Proof, Wish};
use crate::script::Clip;
use std::sync::{Arc, OnceLock};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Microphone,
    Camera,
    Speaker,
    /// No device: whether the page may know the place.
    Place,
    /// Neither: whether it may know what the user has copied.
    Clipboard,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub kind: Kind,
    /// Stays the same as long as the device does.
    pub id: String,
    pub name: String,
}

/// Which microphone, and what is done with its sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ear {
    /// Empty: whichever is usual.
    pub device: String,
    /// Without what comes out of the speakers.
    pub no_echo: bool,
    pub no_noise: bool,
    /// Always about as loud.
    pub even: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Eye {
    /// Empty: whichever is usual.
    pub device: String,
    /// The screen instead of a camera.
    pub screen: bool,
    pub width: u32,
    pub height: u32,
    pub rate: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub sound: Option<Ear>,
    pub picture: Option<Eye>,
    /// Where the computer is, and whether that has to be exact.
    pub place: Option<bool>,
    pub key: Option<Box<Wish>>,
    /// What the user has copied last.
    pub paste: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The user does not want it.
    Denied,
    Missing,
    /// Another program has it, or it is broken.
    Busy,
    /// Such a passkey is there already.
    Known,
    /// No device can do that.
    Unable,
}

pub enum Event {
    /// The names of the devices.
    Allowed {
        sound: Option<String>,
        picture: Option<String>,
    },
    Refused(Why),
    /// Latitude, longitude, how exact that is, height, how exact that is,
    /// direction and speed, with commas; nothing where it is not known.
    Place(String),
    Key(Box<Proof>),
    Clip(Box<Clip>),
    /// Left and right, 48000 times a second.
    Sound(Vec<Frame>),
    /// Brightness and both colours one after the other, as in `Planes`.
    Picture(u32, u32, Vec<u8>),
    /// The device is gone. `true`: the one for pictures.
    Ended(bool),
}

pub type Tell = Arc<dyn Fn(Event) + Send + Sync>;

/// Something that is open. Dropping it closes all.
pub trait Open: Send {
    /// One of both is not needed any more.
    fn stop(&self, picture: bool);
}

pub type Opener = dyn Fn(&Url, Wanted, Tell) -> Option<Box<dyn Open>> + Send + Sync;
/// The names are empty as long as the page was not allowed to use any.
pub type Lister = dyn Fn(&Url) -> Vec<Device> + Send + Sync;
pub type Keeps = dyn Fn(&Url) -> bool + Send + Sync;

pub static HOST: OnceLock<Box<Opener>> = OnceLock::new();
pub static DEVICES: OnceLock<Box<Lister>> = OnceLock::new();
/// Whether the computer itself can keep passkeys and knows its user.
pub static KEEPS: OnceLock<Box<Keeps>> = OnceLock::new();
