//! Reading text aloud with the voices of the system.

#[derive(Clone, Debug, PartialEq)]
pub struct Voice {
    pub name: String,
    /// Such as `hu-HU`.
    pub language: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Say {
    /// Chosen by whoever asks, to tell what the events are about.
    pub id: u32,
    pub text: String,
    /// The name of one of the voices.
    pub voice: String,
    /// How many times as fast as usual.
    pub rate: f32,
    /// From 0 to 2.
    pub pitch: f32,
    pub volume: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Asks for `Event::Voices`.
    Voices,
    Say(Say),
    /// Forgets all that was asked for.
    Stop,
    Pause,
    Resume,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Voices(Vec<Voice>),
    Started(u32),
    /// The word at this place, counted in UTF-16, and its length.
    Word(u32, u32, u32),
    Ended(u32),
    Failed(u32),
}

pub type Tell = Box<dyn Fn(Event) + Send + Sync>;

/// Somebody who may speak. Dropping it stops that.
pub trait Speaker: Send + Sync {
    fn act(&self, a: Action);
}

pub trait Speech: Send + Sync {
    fn open(&self, tell: Tell) -> Box<dyn Speaker>;
}
