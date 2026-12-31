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
    /// Nor this: whether it may show notifications. Its number is `1` for yes
    /// and `0` for no.
    Notes,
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

/// What somebody says, as a text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listen {
    /// Empty: whichever is usual.
    pub language: String,
    /// Not only one sentence.
    pub goes_on: bool,
    /// Also what is only a guess so far.
    pub guesses: bool,
}

/// A notification of the system.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Note {
    /// Nothing is shown: the user is only asked whether that is all right.
    pub ask: bool,
    pub title: String,
    pub body: String,
    pub silent: bool,
    /// Until the user does something with it.
    pub stays: bool,
    /// Red, green, blue and coverage, of [`crate::script::notes::ICON`] pixels on
    /// each side.
    pub icon: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub sound: Option<Ear>,
    pub picture: Option<Eye>,
    /// Where the computer is, and whether that has to be exact.
    pub place: Option<bool>,
    pub key: Option<Box<Wish>>,
    /// What the user has copied last.
    pub paste: bool,
    pub note: Option<Box<Note>>,
    pub listen: Option<Box<Listen>>,
}

impl Wanted {
    /// Whether it is a wish that one question can name. A page never asks for
    /// more at once.
    pub fn is_one(&self) -> bool {
        let seen = self.sound.is_some() || self.picture.is_some();
        let all =
            [seen, self.place.is_some(), self.key.is_some(), self.paste, self.note.is_some(), self.listen.is_some()];
        all.iter().filter(|a| **a).count() == 1
    }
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
    /// The user has chosen a notification.
    Clicked,
    /// What was said, with how sure that is, and whether it stays like that.
    Words(Vec<(String, f32)>, bool),
    /// Somebody begins to make a sound, or is quiet again.
    Voice(bool),
    /// That was no language.
    Nothing,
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

/// Opens a tab for a page, whose notification has just been chosen.
pub type Visitor = dyn Fn(&Url, &Url) -> bool + Send + Sync;

pub static VISIT: OnceLock<Box<Visitor>> = OnceLock::new();
pub static HOST: OnceLock<Box<Opener>> = OnceLock::new();
pub static DEVICES: OnceLock<Box<Lister>> = OnceLock::new();
/// Whether the computer itself can keep passkeys and knows its user.
pub static KEEPS: OnceLock<Box<Keeps>> = OnceLock::new();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_wish_at_a_time() {
        let place = Wanted { place: Some(true), ..Default::default() };
        let hears = Wanted { listen: Some(Box::default()), ..Default::default() };
        assert!(place.is_one() && hears.is_one());
        assert!(!Wanted::default().is_one());
        assert!(!Wanted { paste: true, ..place.clone() }.is_one());
        assert!(!Wanted { listen: hears.listen, ..place }.is_one());
    }
}
