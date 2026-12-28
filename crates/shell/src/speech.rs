//! One voice for all pages: they wait for each other.

use fastshark_engine::speech::{Action, Event, Say, Speaker, Speech, Tell, Voice};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

/// How often to look where the voice is.
const STEP: Duration = Duration::from_millis(25);
/// The system gets its memory back when nothing was said for so long.
const REST: Duration = Duration::from_secs(30);
/// Pieces of one page that may wait.
const MAX_WAITING: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// It has not begun yet.
    Waiting,
    /// The place and the length of the word.
    Speaking(Option<(u32, u32)>),
    Done,
}

/// What the system can do. It stays in one thread.
pub trait Mouth {
    fn voices(&mut self) -> Vec<Voice>;
    /// Begins, and returns at once.
    fn say(&mut self, s: &Say) -> bool;
    fn state(&mut self) -> State;
    fn stop(&mut self);
    fn pause(&mut self, on: bool);
}

enum Order {
    Open(u64, Tell),
    Act(u64, Action),
    Gone(u64),
}

pub struct Voices {
    make: fn() -> Option<Box<dyn Mouth>>,
    line: OnceLock<Mutex<Sender<Order>>>,
    next: Mutex<u64>,
}

struct Page(Sender<Order>, u64);

impl Voices {
    pub fn new(make: fn() -> Option<Box<dyn Mouth>>) -> Voices {
        Voices { make, line: OnceLock::new(), next: Mutex::new(0) }
    }
}

impl Speech for Voices {
    fn open(&self, tell: Tell) -> Box<dyn Speaker> {
        let start = || {
            let (tx, rx) = channel();
            let make = self.make;
            let work = move || Desk::new(make).run(&rx);
            let _ = std::thread::Builder::new().name("speech".into()).stack_size(1 << 20).spawn(work);
            Mutex::new(tx)
        };
        let line = self.line.get_or_init(start).lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        *next += 1;
        let _ = line.send(Order::Open(*next, tell));
        Box::new(Page(line, *next))
    }
}

impl Speaker for Page {
    fn act(&self, a: Action) {
        let _ = self.0.send(Order::Act(self.1, a));
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.0.send(Order::Gone(self.1));
    }
}

struct Now {
    page: u64,
    id: u32,
    started: bool,
    word: Option<(u32, u32)>,
}

struct Desk {
    make: fn() -> Option<Box<dyn Mouth>>,
    mouth: Option<Box<dyn Mouth>>,
    pages: HashMap<u64, Tell>,
    waiting: VecDeque<(u64, Say)>,
    now: Option<Now>,
    /// Pages that have asked for a pause.
    paused: HashSet<u64>,
}

impl Desk {
    fn new(make: fn() -> Option<Box<dyn Mouth>>) -> Desk {
        Desk { make, mouth: None, pages: HashMap::new(), waiting: VecDeque::new(), now: None, paused: HashSet::new() }
    }

    fn run(mut self, orders: &Receiver<Order>) {
        loop {
            let wait = if self.now.is_some() { STEP } else { REST };
            let next = if self.now.is_none() && self.mouth.is_none() {
                orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                orders.recv_timeout(wait)
            };
            match next {
                Ok(o) => self.order(o),
                Err(RecvTimeoutError::Timeout) if self.now.is_none() => self.mouth = None,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.go_on();
        }
    }

    fn mouth(&mut self) -> Option<&mut Box<dyn Mouth>> {
        if self.mouth.is_none() {
            self.mouth = (self.make)();
        }
        self.mouth.as_mut()
    }

    fn tell(&self, page: u64, e: Event) {
        if let Some(tell) = self.pages.get(&page) {
            tell(e);
        }
    }

    fn is_speaking(&self, page: u64) -> bool {
        self.now.as_ref().is_some_and(|n| n.page == page)
    }

    fn order(&mut self, o: Order) {
        match o {
            Order::Open(page, tell) => {
                self.pages.insert(page, tell);
            }
            Order::Gone(page) => {
                self.silence(page);
                self.paused.remove(&page);
                self.pages.remove(&page);
            }
            Order::Act(page, Action::Voices) => {
                let all = self.mouth().map(|m| m.voices()).unwrap_or_default();
                self.tell(page, Event::Voices(all));
            }
            Order::Act(page, Action::Say(s)) => {
                if self.waiting.iter().filter(|w| w.0 == page).count() < MAX_WAITING {
                    self.waiting.push_back((page, s));
                } else {
                    self.tell(page, Event::Failed(s.id));
                }
            }
            Order::Act(page, Action::Stop) => self.silence(page),
            Order::Act(page, a @ (Action::Pause | Action::Resume)) => {
                let on = a == Action::Pause;
                let changed = if on { self.paused.insert(page) } else { self.paused.remove(&page) };
                if changed
                    && self.is_speaking(page)
                    && let Some(m) = &mut self.mouth
                {
                    m.pause(on);
                }
            }
        }
    }

    /// The page has nothing to say any more.
    fn silence(&mut self, page: u64) {
        self.waiting.retain(|w| w.0 != page);
        if self.is_speaking(page) {
            self.now = None;
            if let Some(m) = &mut self.mouth {
                if self.paused.contains(&page) {
                    m.pause(false);
                }
                m.stop();
            }
        }
    }

    fn go_on(&mut self) {
        if let Some(mut n) = self.now.take() {
            match self.mouth.as_mut().map_or(State::Done, |m| m.state()) {
                State::Waiting => self.now = Some(n),
                state => {
                    // Very short ones may be over before anybody has looked.
                    if !std::mem::replace(&mut n.started, true) {
                        self.tell(n.page, Event::Started(n.id));
                    }
                    if let State::Speaking(word) = state {
                        if word != n.word
                            && let Some((at, length)) = word
                        {
                            self.tell(n.page, Event::Word(n.id, at, length));
                        }
                        n.word = word;
                        self.now = Some(n);
                    } else {
                        self.tell(n.page, Event::Ended(n.id));
                    }
                }
            }
        }
        while self.now.is_none() {
            let Some(i) = self.waiting.iter().position(|w| !self.paused.contains(&w.0)) else { return };
            let Some((page, s)) = self.waiting.remove(i) else { return };
            if self.mouth().is_some_and(|m| m.say(&s)) {
                self.now = Some(Now { page, id: s.id, started: false, word: None });
            } else {
                self.tell(page, Event::Failed(s.id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Needs three looks for each piece.
    struct Fake(u32, bool);

    impl Mouth for Fake {
        fn voices(&mut self) -> Vec<Voice> {
            vec![Voice { name: "A".into(), language: "hu-HU".into(), is_default: true }]
        }
        fn say(&mut self, s: &Say) -> bool {
            self.0 = 0;
            s.voice == "A"
        }
        fn state(&mut self) -> State {
            if self.1 {
                return State::Speaking(None);
            }
            self.0 += 1;
            match self.0 {
                1 => State::Waiting,
                2 => State::Speaking(Some((0, 3))),
                _ => State::Done,
            }
        }
        fn stop(&mut self) {}
        fn pause(&mut self, on: bool) {
            self.1 = on;
        }
    }

    fn say(id: u32, voice: &str) -> Action {
        Action::Say(Say { id, text: "abc".into(), voice: voice.into(), rate: 1.0, pitch: 1.0, volume: 1.0 })
    }

    #[test]
    fn pages_take_turns() {
        let all = Voices::new(|| Some(Box::new(Fake(0, false))));
        let (tx, rx) = channel();
        let tx = Arc::new(Mutex::new(tx));
        let open = |name: &'static str| {
            let tx = tx.clone();
            all.open(Box::new(move |e| {
                let _ = tx.lock().expect("sender").send((name, e));
            }))
        };
        let next = || rx.recv_timeout(Duration::from_secs(5)).expect("an event");
        let (a, b) = (open("a"), open("b"));
        a.act(Action::Voices);
        assert!(matches!(next(), ("a", Event::Voices(v)) if v.len() == 1));
        a.act(say(1, "A"));
        b.act(say(1, "nobody"));
        a.act(say(2, "A"));
        assert_eq!(next(), ("a", Event::Started(1)));
        assert_eq!(next(), ("a", Event::Word(1, 0, 3)));
        assert_eq!(next(), ("a", Event::Ended(1)));
        assert_eq!(next(), ("b", Event::Failed(1)));
        assert_eq!(next(), ("a", Event::Started(2)));
        // While one has a pause, the end does not come.
        a.act(Action::Pause);
        a.act(say(3, "A"));
        assert_eq!(next(), ("a", Event::Word(2, 0, 3)));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        // Whoever has gone leaves the voice to the others.
        drop(a);
        b.act(say(7, "A"));
        assert_eq!(next(), ("b", Event::Started(7)));
        b.act(Action::Stop);
        while let Ok((who, e)) = rx.recv_timeout(Duration::from_millis(200)) {
            assert!(who == "b" && matches!(e, Event::Word(7, ..) | Event::Ended(7)));
        }
    }

    /// With the voices of the system, but without a sound.
    #[cfg(windows)]
    #[test]
    fn the_system_speaks() {
        let mut m = crate::os::quiet_mouth().expect("a voice engine");
        let all = m.voices();
        println!("{all:?}");
        let Some(v) = all.first() else { return };
        assert!(v.language.contains('-') && all.iter().filter(|v| v.is_default).count() == 1);
        for pitch in [1.0, 1.5] {
            let text = "One & two <three> four five.".to_string();
            assert!(m.say(&Say { id: 1, text, voice: v.name.clone(), rate: 1.0, pitch, volume: 0.5 }));
            let (mut words, start) = (Vec::new(), std::time::Instant::now());
            loop {
                match m.state() {
                    State::Done => break,
                    State::Speaking(Some(w)) if words.last() != Some(&w) => words.push(w),
                    _ => {}
                }
                assert!(start.elapsed() < Duration::from_secs(30), "it never ends");
                std::thread::sleep(Duration::from_millis(1));
            }
            println!("{pitch}: {words:?} in {:?}", start.elapsed());
            assert!(words.iter().all(|w| w.0 + w.1 <= 28));
        }
    }
}
