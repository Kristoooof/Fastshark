//! Pages with scripts. Each one has a thread that owns its JavaScript, its
//! copy of the document and the event loop. The window sends what the user
//! does and gets back finished layouts, so a slow script never blocks it.

mod affect;
mod canvas;
pub(crate) mod codecs;
mod computed;
mod database;
pub mod frames;
mod gl;
mod grab;
pub mod habits;
mod host;
mod interfaces;
mod lists;
mod load;
pub use load::{Preloaded, preload};
mod media;
mod sound;
pub(crate) use media::can_play;
mod motion;
mod names;
mod nodes;
pub mod notes;
mod pack;
mod ranges;
mod rtc;
pub mod service;
pub mod storage;
pub mod style;
#[cfg(test)]
mod tests;
mod timed;
mod tools;
mod views;
mod way;
pub mod worker;

use crate::css::selector::{Cause, Pseudo, Selector, Traits};
use crate::css::sheet::{MediaQuery, Stylesheet, Viewport};
use crate::dom::{Document, DomBuilder, NodeId};
use crate::fast::{FastHasher, HashMap, HashSet};
use crate::image::ImageData;
use crate::layout::field::{self, Edited, Lines};
use crate::layout::snap::Rest;
use crate::layout::{Area, Kept, Scrolls, image_source};
use crate::motion::Animator;
use crate::net::Flow;
use crate::pads::Pad;
use crate::page::{Engine, Navigation, Page, SheetSource, Sheets, View, Wanted, resolve};
use crate::rules::What;
use crate::select::Spot;
use crate::session::{Effect, Key, Modifiers, Session};
use crate::socket;
use crate::state::{self, Control};
use crate::style::{ComputedStyle, Dirty, StyleTree};
use crate::text::FontData;
use crate::{STACK_SIZE, State, time, waiting};
use fastshark_js::heap::Marker;
use fastshark_js::object::Res;
use fastshark_js::value::{Obj, Value};
use fastshark_js::vm::Vm;
use nodes::{text_value, wrap};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};
use std::hash::Hasher;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use url::Url;

/// What moves by copying and pasting.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub text: Option<String>,
    pub html: Option<String>,
    /// Width, height, and four bytes for each pixel: red, green, blue, coverage.
    pub picture: Option<((u32, u32), Vec<u8>)>,
}

impl Clip {
    pub fn text(text: String) -> Clip {
        Clip { text: Some(text), ..Default::default() }
    }
}

/// What happens in the window.
#[derive(Clone, Debug)]
pub enum Input {
    Viewport(Viewport, f32),
    /// The user has begun to like dark pages, or light ones.
    Scheme,
    /// All game controllers that there are, after `Output::Pads`.
    Pads(Vec<Pad>),
    /// Only visible tabs are laid out, and hidden ones have slow timers.
    Visible(bool),
    Scroll(f32, Scrolls),
    Mouse(Mouse),
    Key(Key),
    KeyUp(Key),
    Paste(Clip),
    /// Copies or cuts what is selected in the focused field.
    Copy {
        cut: bool,
    },
    SelectAll,
    /// The files that a page has asked for.
    Chosen(Vec<Picked>),
    /// The user has let go of files at this place.
    Dropped(f32, f32, Vec<Picked>),
    /// What the user has selected: where that began, and where it ends.
    Selected(Option<(Spot, Spot)>),
    /// The user went to another entry of the history that belongs to this page.
    Went {
        url: Url,
        /// See [`Saved`].
        key: String,
    },
    /// The page has the whole screen now, or not.
    Small(Small),
    Fullscreen(bool),
    HistoryLength(usize),
    /// Images or fonts arrived.
    Resources,
    /// Everything the page needed at first is there.
    Settled,
    /// The tab was not looked at for long. The answer is `Output::Frozen`,
    /// unless the page has something important to do.
    Freeze,
    /// About a page for a frame: its number, that of the load, and the answer.
    Framed(u64, u64, frames::Answer),
    /// A message for a window: the number of its frame or 0, who sent it, and
    /// the origin of that.
    Posted(u64, frames::Address, String, worker::Parcel),
    /// About a window that this page has opened, or that has opened it:
    /// whether it is gone, and its address if the page may know it.
    Window(u64, bool, Option<String>),
    /// The user went into the frame with this number.
    IntoFrame(u64),
    /// Something in the frame with this number shall be seen.
    ToFrame(u64),
    /// Whether the keyboard belongs to the page or a frame in it, whether to
    /// the page itself, and whether another page of the same tab has it.
    Focused(bool, bool, bool),
    /// The page in the frame with this number has the whole screen, or not.
    FrameFull(u64, bool),
    /// The page in the frame with this number is transparent, or not.
    FrameClear(u64, bool),
    /// From the inspector, or for the page that it is. Empty: it was closed.
    Tools(String),
    /// Another tab of the site changed the storage.
    Stored {
        key: Option<String>,
        old: Option<String>,
        new: Option<String>,
        url: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Move,
    Leave,
    Down,
    Up,
    Wheel(i32, i32),
}

#[derive(Clone, Copy, Debug)]
pub struct Mouse {
    pub kind: MouseKind,
    pub x: f32,
    pub y: f32,
    /// 0 is left, 1 middle, 2 right.
    pub button: u8,
    pub buttons: u8,
    pub clicks: u32,
    pub modifiers: Modifiers,
}

/// A file that the user gives to a page.
#[derive(Clone, Debug)]
pub struct Picked {
    pub name: String,
    /// Its media type, if that is known.
    pub kind: String,
    /// In milliseconds since 1970.
    pub modified: f64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

/// About a film in a small window of its own, from the browser.
#[derive(Clone, Copy, Debug)]
pub enum Small {
    /// The user wants the film of this page there.
    Start,
    /// There is a window now, or it has another size.
    Size(u32, u32),
    /// Goes on, or stops.
    Toggle,
    /// There is none any more. `true`: and the film stops.
    Closed(bool),
}

/// Whether somebody can read aloud what a page announces. Otherwise pages do
/// not find `ariaNotify`, and may look for another way.
pub static ANNOUNCES: AtomicBool = AtomicBool::new(true);

/// What the page wants from the window.
pub enum Output {
    /// The page looks different, perhaps because of what was drawn on a
    /// canvas.
    View(View, bool),
    /// A film wants a small window of its own, with its size, or none does.
    Small(Option<(Arc<crate::media::player::Surface>, (u32, u32))>),
    SmallPaused(bool),
    /// Where the cursor is in a text of the page that can be changed.
    Caret(Option<([f32; 4], crate::css::color::Color)>),
    Scroll(f32),
    ScrollBox(NodeId, (f32, f32)),
    Navigate {
        to: Navigation,
        replace: bool,
        new_tab: bool,
    },
    Reload,
    /// Another address for the same page.
    Entry {
        url: Url,
        state: u64,
        replace: bool,
        saved: Saved,
    },
    /// For the current entry of the history.
    Saved(Saved),
    Go(isize),
    /// The page did not use this key; it may scroll.
    Unused(Key),
    Copy(Clip),
    /// This should look selected now, or nothing.
    Select(Option<(Spot, Spot)>),
    /// The page wants the mouse for itself, so it must not select anything.
    NoSelecting,
    Message(String),
    /// The right button was used on this, and no script has prevented it.
    Menu {
        on: NodeId,
        /// Something is selected in the field there.
        selected: bool,
    },
    /// The page wants files of these kinds, one or several.
    Choose {
        accept: String,
        many: bool,
    },
    Close,
    /// The answer goes to the sender; `None` is "cancel".
    Dialog {
        kind: DialogKind,
        text: String,
        value: String,
        answer: Sender<Option<String>>,
    },
    Log {
        level: String,
        text: String,
    },
    /// The page changed its `localStorage`, which other tabs may want to know.
    Stored {
        key: Option<String>,
        old: Option<String>,
        new: Option<String>,
    },
    /// How the page looks now, where its film is in seconds, and what
    /// `Setup::kept` needs to bring it back.
    Frozen(Box<View>, f32, String),
    /// The load event has fired.
    Loaded,
    /// What the page in a frame wants.
    Inner(Arc<crate::frame::Surface>, Box<Output>),
    /// A frame needs a page.
    Frame(Box<frames::Wish>),
    /// A frame that shows a page of another site has this size now.
    FrameSize(u64, f32, f32),
    FrameGone(u64),
    /// The page in a frame has ended.
    Ended,
    /// A frame shows something else, so the page has to be drawn again.
    Repaint,
    /// A message for a window that is not here.
    Post {
        to: frames::Address,
        /// The frame it comes from, or 0.
        from: u64,
        parcel: worker::Parcel,
        /// Only for a page of this origin, or `*`.
        origin: String,
    },
    /// Another page for a window that is not here.
    Lead(u64, Navigation),
    /// Another window, empty without an address. `from` is a frame or 0.
    Popup {
        number: u64,
        from: u64,
        to: Option<Url>,
        name: String,
    },
    /// Close a window, or bring it to the front.
    Shut(u64),
    Front(u64),
    /// The page wants to know about game controllers.
    Pads,
    /// One is to shake for a while: which, for how many milliseconds, and how
    /// strongly on both sides.
    Rumble {
        pad: u8,
        time: u32,
        strong: f32,
        weak: f32,
    },
    /// For those who do not see the page, and whether it is urgent.
    Announce(String, bool),
    /// A film has another picture.
    Film,
    /// To the other end of the inspector.
    Tools(String),
    /// The inspector wants to see where this element is, with its margins.
    Light(Option<(NodeId, [f32; 4])>),
    /// The mouse chooses an element for the inspector.
    Picking(bool),
    /// The page wants the whole screen, or not any more.
    Fullscreen(bool),
    /// A film is playing, so the screen should stay on.
    Awake(bool),
}

type Sink = Arc<dyn Fn(Output) + Send + Sync>;

/// Where a page gets its messages. The pages in its frames share the thread,
/// so each message says for which of them it is.
#[derive(Clone)]
pub(crate) struct Inbox {
    to: Sender<(u64, Msg)>,
    /// See `World::number`.
    world: u64,
}

impl Inbox {
    /// Fails when the thread is gone.
    pub(crate) fn send(&self, m: Msg) -> Result<(), ()> {
        self.to.send((self.world, m)).map_err(drop)
    }
}

/// The window's end of a page with scripts. Dropping it ends them.
pub struct Script {
    inbox: Inbox,
    /// Missing for a page in a frame, which ends with the page around.
    stop: Option<Arc<AtomicBool>>,
    /// The frame it is in.
    frame: Option<u64>,
}

impl Script {
    pub(crate) fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    pub fn send(&self, i: Input) {
        let _ = match self.frame {
            Some(f) => self.inbox.send(Msg::Inside(f, i)),
            None => self.inbox.send(Msg::Input(i)),
        };
    }

    /// The page in a frame, which `Output::Inner` came from.
    pub fn inside(&self, frame: u64) -> Script {
        Script { inbox: self.inbox.clone(), stop: None, frame: Some(frame) }
    }
}

impl Script {
    /// Fails when the thread has ended.
    pub(crate) fn tell(&self, m: Msg) -> bool {
        self.inbox.send(m).is_ok()
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        if let Some(s) = &self.stop {
            s.store(true, Ordering::Relaxed);
            let _ = self.inbox.send(Msg::Stop);
        }
    }
}

/// What a script keeps in an entry of the history: names that no other entry
/// has, and bytes that only the page can read. The key stays when the page is
/// replaced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub key: String,
    pub id: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Past {
    pub url: Url,
    pub saved: Saved,
    /// It belongs to the same page as the current one.
    pub same: bool,
}

/// The history of the tab as far as a page may know it.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub length: usize,
    /// Entries around the current one, all of the same origin.
    pub past: Vec<Past>,
    /// The current one among them.
    pub at: usize,
    /// 0 for a new entry, 1 for one in place of another, 2 for an old one, and
    /// 3 if it was loaded again.
    pub kind: u8,
    /// The one before, if it is among them.
    pub from: Option<usize>,
    /// The one that this has replaced, if that was of the same origin.
    pub replaced: Option<Past>,
}

impl From<usize> for History {
    fn from(length: usize) -> History {
        History { length, ..History::default() }
    }
}

pub struct Setup {
    /// The tab that is heard when something here plays, see [`crate::media::sound::Mixer::copy`].
    pub tab: u64,
    pub viewport: Viewport,
    pub scale: f32,
    pub visible: bool,
    /// The address with its fragment.
    pub url: Url,
    pub referrer: Option<Url>,
    pub history: History,
    /// `sessionStorage` of the tab.
    pub storage: storage::Shared,
    /// Checks every layout against one made from the start. For tests.
    pub verify: bool,
    /// Set if this is no page at all.
    pub worker: Option<worker::Origin>,
    pub files: Files,
    /// What the user had done before the page was frozen.
    pub kept: Option<String>,
    /// Set if the page is in a frame of another one that is not here.
    pub around: Option<frames::Around>,
    /// Set if a page has opened this window and wants to hear of it.
    pub opener: Option<frames::Opener>,
}

/// Files that scripts made, with their type, by address. A page and its
/// workers have the same.
pub type Files = Arc<Mutex<HashMap<String, (String, Vec<u8>)>>>;

/// Whether the page has anything to run.
pub fn is_needed(page: &Page) -> bool {
    let doc = &page.doc;
    // Animations need the event loop as well.
    page.moves()
        || doc.descendants(Document::ROOT).any(|n| {
            matches!(
                doc.tag(n),
                Some("script" | "video" | "audio" | "iframe" | "select" | "input" | "textarea" | "marquee")
            ) || doc.tag(n).is_some_and(crate::svg::timed::is_timed)
                || doc.attrs(n).any(|(k, _)| k.starts_with("on") && k.len() > 3)
        })
}

pub fn start(engine: Arc<Engine>, page: Arc<Page>, setup: Setup, sink: Sink) -> Option<Script> {
    let (to, messages) = channel();
    let inbox = Inbox { to, world: worker::next_id() };
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, flag) = (inbox.clone(), stop.clone());
    let work = move || {
        let failed = sink.clone();
        let run = std::panic::AssertUnwindSafe(|| run(engine, page, setup, sink, tx, &messages, flag));
        if std::panic::catch_unwind(run).is_err() {
            failed(Output::Log { level: "error".into(), text: "Belső hiba: az oldal szkriptjei leálltak.".into() });
        }
    };
    let builder = std::thread::Builder::new().name("script".into()).stack_size(2 * STACK_SIZE);
    builder.spawn(work).ok()?;
    Some(Script { inbox, stop: Some(stop), frame: None })
}

/// From so many questions about places on, all are measured at once.
const MANY_BOXES: u32 = 60;

type Tags = ((u64, usize), crate::fast::HashSet<Box<str>>);

/// While a page is being set up, most functions run a few times and never
/// again. Machine code for them costs more than it saves, so for this time it
/// takes so many times more rounds.
const SETTING_UP: (Duration, u32) = (Duration::from_secs(5), 5);

/// Everything that reaches the thread of a page.
pub(crate) enum Msg {
    Input(Input),
    Stop,
    /// A canvas that this element has given away looks different.
    Placed(NodeId, Arc<crate::image::ImageData>, bool),
    /// A context has something new.
    Gl(u64),
    /// From a microphone or a camera.
    Grab(u64, Box<crate::capture::Event>),
    /// Something has happened in a call.
    Rtc(u64, Box<crate::rtc::peer::Happened>),
    Script {
        ticket: u64,
        result: load::Loaded,
    },
    Module {
        url: String,
        result: load::Loaded,
    },
    Sheet {
        node: NodeId,
        key: u64,
        sheets: Option<Sheets>,
    },
    /// A part of an answer; `None` at the end.
    Flow {
        id: u64,
        part: Result<Option<Flow>, String>,
    },
    Images,
    /// For the page in the frame with this number.
    Inside(u64, Input),
    /// A page for a frame is ready.
    Framed {
        number: u64,
        load: u64,
        page: Arc<Page>,
        alias: Option<&'static str>,
    },
    /// A message of a script in another thread.
    Packed(worker::To, worker::Parcel),
    Socket(u64, socket::Event),
    Way(u64, socket::Event),
    Note(u64, &'static str),
    Speech(crate::speech::Event),
    /// From a decoder of the page, by its number.
    Decoded(u64, Box<codecs::Done>),
    Database(crate::database::Happened),
    /// An event for a service worker, with the number for its answer.
    Service(u64, Option<Box<crate::services::Event>>),
    /// A service worker of this origin is in another state.
    Services(u64, Option<crate::services::State>, Box<crate::services::Seen>),
    /// Something in the background is ready, for this callback.
    Done(usize, service::Make),
    /// The element, the number of its film, and what happened.
    Film(NodeId, u64, crate::media::player::Event),
    /// Of a graph of Web Audio: nodes that have ended, and what scripts
    /// have to make.
    Sound(u64, Vec<u32>, Vec<crate::media::graph::Wish>),
    /// For a script that makes sound: its node, what comes in, and where the
    /// answer goes.
    Quantum(u32, Box<crate::media::graph::Piece>, Sender<sound::Answer>),
}

/// A stylesheet with the element it comes from.
struct Part {
    node: NodeId,
    key: u64,
    sheets: Sheets,
    /// What each of the sheets was made from, if they are pieces of one.
    pieces: Vec<u64>,
}

/// Cuts a long list of rules into pieces. Where it is cut depends on the rules
/// there, so that another rule in between only makes one piece a different one.
fn pieces(rules: &[Box<str>]) -> Option<Vec<&[Box<str>]>> {
    const FEW: usize = 64;
    // These say something about what comes before or after them.
    let is_special = |r: &str| ["@import", "@layer", "@charset", "@namespace"].iter().any(|s| r.starts_with(s));
    if rules.len() <= FEW || rules.iter().any(|r| is_special(r)) {
        return None;
    }
    let ends = |r: &str| {
        let mut h = FastHasher::default();
        h.write(r.as_bytes());
        // The upper part is mixed best.
        (h.finish() >> 40).is_multiple_of(FEW as u64)
    };
    Some(rules.split_inclusive(|r| ends(r)).collect())
}

struct Timer {
    f: usize,
    args: Vec<usize>,
    repeat: Option<Duration>,
    depth: u32,
}

/// Styles of the last layout and what they were made for.
struct Last {
    styles: Arc<StyleTree>,
    state: Arc<State>,
    viewport: Viewport,
    /// Images and fonts that were there.
    version: u64,
}

/// One page as its scripts see it.
pub(crate) struct World {
    engine: Arc<Engine>,
    /// See `Setup::tab`.
    tab: u64,
    /// As it was laid out last.
    page: Arc<Page>,
    sink: Sink,
    inbox: Inbox,
    frames: HashMap<NodeId, frames::Frame>,
    /// The frame it is in.
    above: Option<frames::Above>,
    /// The same if the browser looks after that.
    around: Option<frames::Around>,
    opener: Option<frames::Opener>,
    /// The names of the windows that the page has opened.
    popups: Vec<String>,
    /// What the address looks like, for pages without one.
    alias: Option<&'static str>,
    /// A worker, and no page at all.
    worker: bool,
    /// The frame is gone, or shows another page.
    ended: bool,
    /// It has another size than before.
    resized: bool,

    dom: DomBuilder,
    session: Session,
    documents: HashSet<NodeId>,
    /// Those of XML, with their content type.
    xml: HashMap<NodeId, String>,
    /// The document that nodes in no tree belong to, if it is another one.
    owners: HashMap<NodeId, NodeId>,
    /// Contents of `<template>` elements.
    contents: HashMap<NodeId, NodeId>,
    wrappers: Wrappers,
    /// What was searched for since the last change of the document, whose
    /// number comes first.
    found: (u64, VecDeque<(Search, Vec<NodeId>)>),
    protos: HashMap<Box<str>, Obj>,
    lists: [Option<Obj>; 3],
    live: lists::Lists,
    style_proto: Option<Obj>,
    node_proto: Option<Obj>,
    /// Custom elements with their prototype and the attributes they watch.
    customs: HashMap<String, (Obj, Vec<String>)>,
    dollar: Obj,
    ids: HashMap<String, NodeId>,
    selectors: HashMap<String, Arc<Vec<Selector>>>,
    observing: bool,
    /// What every `MutationObserver` wants to know about which node.
    watches: Vec<(NodeId, Rc<nodes::Watch>)>,
    /// The same for what was just taken out, until everybody has heard of it.
    passing: HashMap<NodeId, Vec<Rc<nodes::Watch>>>,
    /// Nodes that no script knows any more, and that can go unless their tree
    /// is still in use.
    unused: Vec<NodeId>,
    /// Scripts have ranges, which change with the document.
    ranging: bool,
    /// Scripts have attributes as objects.
    attr_nodes: bool,
    /// Events somebody ever asked for; nothing else needs to be sent.
    listened: HashSet<String>,
    /// Names after `on` that appear as attributes.
    inline: HashSet<String>,

    /// The page looks different now.
    changed: bool,
    sheets_changed: bool,
    /// The rules look at other things now.
    traits_changed: bool,
    parts: Vec<Part>,
    /// Rules that scripts put into `<style>` elements.
    rules: HashMap<NodeId, Vec<Box<str>>>,
    /// Elements that hold the declarations of a rule.
    rule_styles: HashSet<NodeId>,
    /// Sheets that scripts made, by their number, and the trees that use them.
    made: HashMap<u32, Arc<Stylesheet>>,
    adopted: HashMap<NodeId, Vec<u32>>,
    /// Sheets written into shadow trees; many copies have the same.
    inline_sheets: HashMap<u64, Sheets>,
    /// Hosts whose slots may hold something else now.
    slotted: Vec<NodeId>,
    slots_told: bool,
    /// The document of what lies in templates.
    inert: Option<NodeId>,
    styles: Option<Arc<StyleTree>>,
    /// What the last layout left, for doing only what is new.
    last: Option<Last>,
    /// What may look different since then.
    dirty: Dirty,
    /// Elements inside of which something may be different, and why.
    below: HashMap<NodeId, Vec<Cause>>,
    /// Names of the elements that came or went since then.
    came: crate::fast::HashSet<u64>,
    /// Elements with other content or attributes since the last layout.
    touched: HashSet<NodeId>,
    /// Elements whose style was exchanged in the finished layout.
    restyled: HashSet<NodeId>,
    /// How often somebody wanted to know the size of something since the last
    /// layout.
    asked: u32,
    /// Nodes with other children than before.
    rearranged: crate::fast::HashSet<NodeId>,
    kept: Kept,
    traits: Traits,
    view: Option<View>,
    boxes: Option<crate::layout::Areas>,
    /// Number of layouts so far, and the one that watchers have seen.
    laid: u64,
    watched: u64,
    /// The window has this layout already.
    shown: bool,
    /// Whether the last layout may need pictures nobody has asked for.
    unasked: bool,
    /// When to forget what is only kept to be quick.
    quiet: Option<Instant>,
    animator: Animator,
    /// Notifications that are shown, and questions about them.
    notes: HashMap<u64, Box<dyn crate::capture::Open>>,
    /// Animations that are written into drawings.
    timed: crate::svg::timed::Timed,
    views: views::Views,
    /// See `Output::Picking`.
    picking: bool,
    /// Pictures with animations so far, and whether nobody sees them.
    ticks: (u32, bool),
    verify: bool,

    viewport: Viewport,
    scale: f32,
    /// See [`Input::Focused`].
    focused: (bool, bool),
    visible: bool,
    scroll: f32,
    scrolls: Scrolls,
    /// Those that have moved because of the last layout.
    pulled: Vec<NodeId>,
    /// What scrolled boxes have come to rest on.
    rests: HashMap<NodeId, Rest>,
    url: Url,
    /// What its address says about the text to show, see `host::directive_of`.
    directive: Option<String>,
    /// The next text that becomes code is allowed already.
    checked: bool,
    /// Connections that the page itself forbids.
    barred: HashSet<u64>,
    referrer: Option<Url>,
    history: usize,
    /// Until the page has asked for it.
    past: History,
    ready: load::Ready,
    loader: load::Loader,

    timers: HashMap<u64, Timer>,
    due: BinaryHeap<Reverse<(Instant, u64)>>,
    next_id: u64,
    depth: u32,
    tasks: VecDeque<usize>,
    wants_frame: bool,
    next_frame: Instant,
    started: Instant,
    requests: HashMap<u64, host::Asked>,
    /// Pictures whose `load` event was sent, with their address.
    images: HashMap<NodeId, Arc<str>>,
    loading_images: usize,
    /// Scripts want to know when fonts have come.
    fonts_watched: bool,
    /// Pictures outside of the page, which scripts load ahead.
    loose_images: Vec<NodeId>,
    canvases: HashMap<NodeId, crate::canvas::Canvas>,
    /// Those of them that an element elsewhere shows.
    places: HashMap<NodeId, canvas::Place>,
    /// Such an element here has something new.
    placed: bool,
    /// WebGL on them.
    contexts: HashMap<u64, gl::Context>,
    talks: rtc::Talks,
    /// Microphones and cameras that are open.
    grabs: HashMap<u64, grab::Grab>,
    films: HashMap<NodeId, media::Film>,
    sounds: sound::Sounds,
    /// Styles inside of what is not shown, and the styles they belong to.
    unseen: (Option<Arc<StyleTree>>, HashMap<NodeId, Arc<ComputedStyle>>),
    /// The list of a `<select>`, while it is open.
    choice: Option<NodeId>,
    /// The mouse selects text in the focused field; what it began with.
    marking: Option<std::ops::Range<usize>>,
    /// The mouse holds a slider.
    sliding: bool,
    /// Nobody is told about scrolling.
    trying: bool,
    /// The user has clicked or typed here, or came by a link.
    active: bool,
    packers: std::collections::BTreeMap<u64, pack::Packer>,
    /// Of texts that arrive in parts.
    decoders: std::collections::BTreeMap<u64, encoding_rs::Decoder>,
    /// When the user did so last.
    acted: Option<Instant>,
    /// Where that was, if it was the mouse.
    acted_at: Option<(f32, f32)>,
    /// An element covers the page.
    full: bool,
    /// The film that is shown in a small window of its own.
    small: Option<NodeId>,

    pressed: Option<NodeId>,
    over: Option<NodeId>,
    /// Where the mouse rests on the page.
    mouse: Option<Mouse>,
    /// The page looks different, so something else may be under the mouse.
    moved: bool,
    /// When that was checked last.
    looked: Instant,
    files: Files,
    workers: HashMap<u64, Script>,
    /// Those that other pages may use as well.
    shared_workers: Vec<Arc<worker::Shared>>,
    /// This is one of them.
    shared: Option<Weak<worker::Shared>>,
    sockets: HashMap<u64, Box<dyn socket::Line>>,
    /// Films and sound that scripts take apart.
    codecs: HashMap<u64, Sender<codecs::Job>>,
    /// Files of the site that this page is working on.
    held_files: Vec<database::Held>,
    /// Pictures that streams have taken from canvases, by the stream.
    watched_canvases: HashMap<u64, Arc<crate::image::Bitmap>>,
    /// Text that scripts have marked, from the lowest to the topmost.
    marked: Vec<crate::select::Marked>,
    /// Reads aloud for this page.
    speaker: Option<Box<dyn crate::speech::Speaker>>,
    /// The number a worker has in the thread that made it.
    /// The script of this worker has not run yet.
    worker_begins: bool,
    /// Set for a service worker.
    duty: Option<service::Duty>,
    parent: Option<(u64, Inbox)>,
    leaving: bool,
    /// Tells this thread apart from all others.
    number: u64,
    /// The databases of its origin, once it has asked for them.
    tables: Option<Arc<crate::database::Origin>>,
    /// See `SETTING_UP`.
    setting_up: bool,
    /// The names of all elements, and the state of the document they are from.
    tags: Option<Tags>,
    storage: storage::Shared,
    /// What the user had done before the page was frozen.
    thaw: Option<String>,
}

fn world(vm: &mut Vm) -> &mut World {
    vm.host.as_mut().and_then(|h| h.downcast_mut()).unwrap_or_else(|| unreachable!("the page is set up first"))
}

fn world_ref(vm: &Vm) -> Option<&World> {
    vm.host.as_ref()?.downcast_ref()
}

/// Calls a function of the prelude.
fn hook(vm: &mut Vm, name: &str, args: &[Value]) -> Res {
    let dollar = world(vm).dollar;
    let key = vm.heap.key(name);
    let f = vm.get(dollar, key)?;
    vm.call(&f, Value::Undefined, args)
}

/// The prelude is ours and the same for all pages, whatever their site is.
fn prelude() -> Option<&'static Arc<fastshark_js::code::Code>> {
    static CODE: OnceLock<Option<Arc<fastshark_js::code::Code>>> = OnceLock::new();
    CODE.get_or_init(|| {
        let source = fastshark_js::code::Source::platform("fastshark", include_str!("prelude.js"));
        // Written by `cargo run -p fastshark-js --example contents`; a test
        // notices if that was forgotten.
        let ast = fastshark_js::parser::parse_with(&source.text(), include_str!("prelude.txt"));
        match ast.and_then(|p| fastshark_js::compiler::compile(&p, source.clone())) {
            Ok(c) => Some(c),
            Err(e) => unreachable!("prelude, line {}: {}", source.place(e.pos).0, e.message),
        }
    })
    .as_ref()
}

fn run(
    engine: Arc<Engine>,
    page: Arc<Page>,
    setup: Setup,
    sink: Sink,
    inbox: Inbox,
    messages: &Receiver<(u64, Msg)>,
    stop: Arc<AtomicBool>,
) {
    let mut vm = Vm::new();
    vm.time_zone = time::zone_offset;
    vm.zone = time::zone().into();
    vm.guard = Some(host::guard);
    vm.language = engine.net.language.as_deref().and_then(|l| l.split([',', ';']).next()).unwrap_or("en-US").into();
    vm.interrupt = Some(stop);
    vm.trace_host = Some(trace);
    vm.collected = Some(collected);
    vm.importer = Some(load::import);
    set_up(&mut vm, engine, page, &setup, sink, inbox);
    if !run_prelude(&mut vm, setup.worker.as_ref()) {
        return;
    }
    vm.collect(&[]);
    vm.heap.shrink();
    if setup.worker.is_none() {
        vm.limits.hot *= SETTING_UP.1;
    }
    match &setup.worker {
        Some(o) => {
            worker::begin(&mut vm, o);
            if !o.module {
                vm.enter(|vm| hook(vm, "begun", &[]).map(drop)).unwrap_or_default();
            }
        }
        None => load::begin(&mut vm),
    }
    event_loop(&mut vm, messages);
}

/// Makes the data for the world in use.
fn set_up(vm: &mut Vm, engine: Arc<Engine>, page: Arc<Page>, setup: &Setup, sink: Sink, inbox: Inbox) {
    let dollar = vm.plain_object();
    vm.heap.make_unique(dollar);
    let number = inbox.world;
    let page_moves = page.moves();
    let is_visited = setup.history.length > 1;
    let mut url = setup.url.clone();
    let directive = host::directive_of(&mut url);
    let mut w = World {
        dom: DomBuilder::from(page.doc.clone()),
        parts: page
            .parts()
            .into_iter()
            .map(|(node, key, sheets)| Part { node, key, sheets, pieces: Vec::new() })
            .collect(),
        page,
        engine,
        tab: setup.tab,
        sink,
        inbox,
        frames: HashMap::default(),
        above: None,
        around: setup.around.clone(),
        opener: setup.opener.clone(),
        popups: Vec::new(),
        alias: None,
        worker: setup.worker.is_some(),
        ended: false,
        resized: false,
        session: Session::default(),
        documents: HashSet::default(),
        xml: HashMap::default(),
        owners: HashMap::default(),
        contents: HashMap::default(),
        wrappers: Wrappers::default(),
        found: Default::default(),
        protos: HashMap::default(),
        lists: [None; 3],
        live: Default::default(),
        style_proto: None,
        node_proto: None,
        customs: HashMap::default(),
        dollar,
        ids: HashMap::default(),
        selectors: HashMap::default(),
        observing: false,
        watches: Vec::new(),
        passing: HashMap::default(),
        unused: Vec::new(),
        ranging: false,
        attr_nodes: false,
        listened: HashSet::default(),
        inline: HashSet::default(),
        changed: false,
        sheets_changed: false,
        traits_changed: false,
        rules: HashMap::default(),
        rule_styles: HashSet::default(),
        made: HashMap::default(),
        adopted: HashMap::default(),
        inline_sheets: HashMap::default(),
        slotted: Vec::new(),
        slots_told: false,
        inert: None,
        styles: None,
        last: None,
        dirty: Dirty::default(),
        below: HashMap::default(),
        came: Default::default(),
        touched: HashSet::default(),
        restyled: HashSet::default(),
        asked: 0,
        rearranged: Default::default(),
        kept: Kept::default(),
        traits: Traits::default(),
        view: None,
        boxes: None,
        laid: 0,
        watched: 0,
        // The window only knows how things look at first.
        shown: !page_moves,
        unasked: false,
        quiet: None,
        animator: Animator::default(),
        notes: HashMap::default(),
        timed: Default::default(),
        views: Default::default(),
        picking: false,
        ticks: (0, false),
        verify: setup.verify,
        viewport: setup.viewport,
        scale: setup.scale,
        visible: setup.visible,
        focused: (setup.visible && setup.around.is_none(), setup.visible && setup.around.is_none()),
        scroll: 0.0,
        scrolls: Scrolls::default(),
        pulled: Vec::new(),
        rests: HashMap::default(),
        directive,
        checked: false,
        barred: HashSet::default(),
        url,
        referrer: setup.referrer.clone(),
        history: setup.history.length,
        past: setup.history.clone(),
        ready: load::Ready::Loading,
        loader: load::Loader::default(),
        timers: HashMap::default(),
        due: BinaryHeap::new(),
        next_id: 0,
        depth: 0,
        tasks: VecDeque::new(),
        wants_frame: false,
        next_frame: Instant::now(),
        started: Instant::now(),
        requests: HashMap::default(),
        images: HashMap::default(),
        loading_images: 0,
        fonts_watched: false,
        loose_images: Vec::new(),
        canvases: HashMap::default(),
        places: HashMap::default(),
        placed: false,
        contexts: HashMap::default(),
        talks: Default::default(),
        grabs: HashMap::default(),
        films: HashMap::default(),
        sounds: Default::default(),
        trying: false,
        choice: None,
        marking: None,
        sliding: false,
        unseen: Default::default(),
        active: is_visited,
        packers: Default::default(),
        decoders: Default::default(),
        acted: None,
        acted_at: None,
        full: false,
        small: None,
        pressed: None,
        over: None,
        mouse: None,
        moved: false,
        looked: Instant::now(),
        files: setup.files.clone(),
        workers: HashMap::default(),
        shared_workers: Vec::new(),
        shared: setup.worker.as_ref().and_then(|o| o.shared.clone()),
        sockets: HashMap::default(),
        codecs: HashMap::default(),
        held_files: Vec::new(),
        watched_canvases: HashMap::default(),
        marked: Vec::new(),
        speaker: None,
        parent: setup.worker.as_ref().and_then(|o| Some((o.id, o.parent.clone()?))),
        worker_begins: setup.worker.is_some(),
        duty: setup.worker.as_ref().and_then(|o| o.service.clone()).map(service::Duty::new),
        leaving: false,
        number,
        tags: None,
        setting_up: setup.worker.is_none(),
        tables: None,
        storage: setup.storage.clone(),
        thaw: setup.kept.clone(),
    };
    let traits = w.page.traits();
    w.traits = traits;
    if let Some(k) = w.page.xml {
        w.xml.insert(Document::ROOT, k.into());
    }
    w.enter_services();
    vm.host = Some(Box::new(w));
    world(vm).note(Document::ROOT, true);
}

/// Prepares the world in use for scripts. Returns false if that failed.
fn run_prelude(vm: &mut Vm, worker: Option<&worker::Origin>) -> bool {
    let dollar = world(vm).dollar;
    let ok = vm.enter(|vm| {
        host::install(vm, dollar)?;
        if let Some(o) = worker {
            let about = vec![
                text_value(o.url.as_str()),
                text_value(&o.name),
                Value::Bool(o.module),
                Value::Bool(o.service.is_some()),
                Value::Bool(o.shared.is_some()),
                Value::Num(o.sound.into()),
            ];
            let about = Value::Obj(vm.new_array(about));
            nodes::put(vm, dollar, "worker", about);
        }
        let Some(code) = prelude() else { return Ok(Value::Undefined) };
        vm.platform = Some(code.source.clone());
        vm.is_real = Some(interfaces::is_real);
        let global = vm.global;
        let before = interfaces::known(vm, global);
        let f = vm.run_code(code)?;
        let result = vm.call(&f, Value::Undefined, &[Value::Obj(dollar)]);
        interfaces::finish(vm, global, &before);
        result
    });
    if let Err(e) = ok {
        let text = vm.display(&e);
        (world(vm).sink)(Output::Log { level: "error".into(), text: format!("prelude: {text}") });
        return false;
    }
    true
}

/// Which node objects belong together: those of one tree live as long as any
/// of them does, and those of the page as long as the page.
fn trace(vm: &Vm, realm: u32, m: &mut Marker) {
    let Some(w) = vm.host_of(realm).and_then(|h| h.downcast_ref::<World>()) else { return };
    w.trace_frames(m);
    m.object(w.dollar);
    w.protos.values().for_each(|o| m.object(*o));
    w.customs.values().for_each(|c| m.object(c.0));
    w.lists.iter().chain([&w.style_proto]).flatten().for_each(|o| m.object(*o));
    if m.only_new {
        // `wrap` has told about them.
        return;
    }
    // Somebody waits for these, although nothing else may know them.
    w.loose_images.iter().filter_map(|n| w.wrappers.get(n.0)).for_each(|o| m.object(o));
    let mut groups: HashMap<NodeId, Vec<Obj>> = HashMap::default();
    for (n, o) in w.wrappers.iter() {
        groups.entry(w.owner(NodeId(n))).or_default().push(o);
    }
    for (top, all) in groups {
        if top == Document::ROOT { all.iter().for_each(|o| m.object(*o)) } else { m.group(all) }
    }
}

/// Where somebody searched, whether for the first one only, and for what.
type Search = (NodeId, bool, Box<str>);

/// The objects that scripts know nodes by, by the number of the node.
#[derive(Default)]
struct Wrappers(Vec<Option<Obj>>);

impl Wrappers {
    fn get(&self, node: u32) -> Option<Obj> {
        self.0.get(node as usize).copied().flatten()
    }

    fn insert(&mut self, node: u32, o: Obj) {
        let i = node as usize;
        if i >= self.0.len() {
            self.0.resize(i + 1, None);
        }
        self.0[i] = Some(o);
    }

    fn remove(&mut self, node: u32) {
        if let Some(o) = self.0.get_mut(node as usize) {
            *o = None;
        }
    }

    fn iter(&self) -> impl Iterator<Item = (u32, Obj)> + '_ {
        self.0.iter().enumerate().filter_map(|(i, o)| o.map(|o| (i as u32, o)))
    }
}

/// Forgets trees that nobody can reach any more.
fn collected(vm: &mut Vm) {
    for r in 0..vm.realms() {
        if vm.host_of(r).is_some() {
            vm.in_realm(r, clean_up);
        }
    }
}

fn clean_up(vm: &mut Vm) {
    let Some(w) = world_ref(vm) else { return };
    let dead: Vec<u32> = w.wrappers.iter().filter(|(_, o)| !vm.heap.is_live(*o)).map(|(n, _)| n).collect();
    let w = world(vm);
    for n in &dead {
        w.wrappers.remove(*n);
    }
    if !w.live.is_empty() {
        let mut live = std::mem::take(&mut w.live);
        live.clean(|o| vm.heap.is_live(o));
        world(vm).live = live;
    }
    // A function that changes the page may have nodes in its hands that are
    // not part of it at the moment.
    let waits = vm.is_in_native();
    let w = world(vm);
    w.unused.extend(dead.iter().map(|n| NodeId(*n)));
    if waits {
        return;
    }
    let dead = std::mem::take(&mut w.unused);
    let tops: HashSet<NodeId> = dead.iter().map(|n| w.owner(*n)).filter(|t| *t != Document::ROOT).collect();
    let watched = w.watches.iter().map(|x| x.0).chain(w.passing.keys().copied());
    let alive: HashSet<NodeId> = w.wrappers.iter().map(|(n, _)| NodeId(n)).chain(watched).map(|n| w.owner(n)).collect();
    for t in tops.difference(&alive) {
        w.free(*t);
    }
}

impl World {
    fn used(&mut self, mouse: bool) {
        if self.session.used(mouse) {
            self.state_changed();
        }
    }

    /// Top of the tree of a node. The content of a template goes with it.
    fn owner(&self, id: NodeId) -> NodeId {
        let mut top = self.doc().top(id);
        for _ in 0..4096 {
            if top == Document::ROOT || !self.doc().is_fragment(top) {
                break;
            }
            if let Some(host) = self.doc().host(top) {
                top = self.doc().top(host);
                continue;
            }
            let Some((t, _)) = self.contents.iter().find(|(_, c)| **c == top) else { break };
            top = self.doc().top(*t);
        }
        top
    }

    fn free(&mut self, top: NodeId) {
        let all: Vec<NodeId> = std::iter::once(top).chain(self.doc().descendants(top)).collect();
        for n in &all {
            if let Some(c) = self.contents.remove(n) {
                self.free(c);
            }
            if let Some(root) = self.doc().shadow_root(*n) {
                self.adopted.remove(&root);
                self.free(root);
            }
            Arc::make_mut(&mut self.session.state).forget(*n);
            self.rules.remove(n);
            self.rule_styles.remove(n);
            self.images.remove(n);
            self.canvases.remove(n);
            self.places.remove(n);
            self.films.remove(n);
            self.sounds.taps.remove(n);
            self.sounds.speakers.remove(n);
            self.documents.remove(n);
            self.xml.remove(n);
            self.owners.remove(n);
            self.inert = self.inert.filter(|i| i != n);
            self.loader.started.remove(n);
            self.scrolls.remove(n);
            self.rests.remove(n);
            self.unseen.1.remove(n);
        }
        // The next one with that number has nothing to do with it.
        self.timed.forget(&all);
        self.pulled.retain(|n| !all.contains(n));
        self.choice = self.choice.filter(|n| !all.contains(n));
        self.loose_images.retain(|n| !all.contains(n));
        self.unused.retain(|n| !all.contains(n));
        self.pressed = self.pressed.filter(|n| !all.contains(n));
        self.over = self.over.filter(|n| !all.contains(n));
        self.dom.free(top);
    }

    /// Frees a removed tree at once if no script has seen anything of it.
    fn free_unknown(&mut self, top: NodeId) {
        let known = |n: NodeId| self.wrappers.get(n.0).is_some() || self.contents.contains_key(&n);
        if !std::iter::once(top).chain(self.doc().deep(top)).any(known) {
            self.free(top);
        }
    }

    /// Looks through new markup for what needs attention.
    fn note(&mut self, root: NodeId, run: bool) {
        let doc = self.dom.doc.clone();
        for n in doc.deep(root) {
            for (k, _) in doc.attrs(n) {
                if let Some(event) = k.strip_prefix("on") {
                    self.inline.insert(event.into());
                    self.listened.insert(event.into());
                }
            }
            if !run && doc.tag(n) == Some("script") {
                self.loader.started.insert(n);
            }
            // What is inside of a template is not part of the page.
            if doc.tag(n) == Some("template") && doc.first_child(n).is_some() {
                self.content(n);
            }
        }
    }

    fn content(&mut self, template: NodeId) -> NodeId {
        if let Some(c) = self.contents.get(&template) {
            return *c;
        }
        let f = self.dom.create_fragment();
        let children: Vec<NodeId> = self.doc().children(template).collect();
        children.into_iter().for_each(|c| self.dom.insert(f, c, None));
        self.contents.insert(template, f);
        f
    }

    /// Fields that belong to a form, in order.
    fn controls(&self, form: NodeId) -> Vec<NodeId> {
        let doc = self.doc();
        let is_field = |n: &NodeId| {
            matches!(doc.tag(*n), Some("input" | "select" | "textarea" | "button" | "fieldset" | "output" | "object"))
                && doc.attr(*n, "type").is_none_or(|t| !t.eq_ignore_ascii_case("image"))
        };
        let top = doc.top(form);
        doc.descendants(top).filter(is_field).filter(|n| state::form_of(doc, *n) == Some(form)).collect()
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn base(&self) -> Url {
        if !self.sheets_changed && !self.changed && self.page.url == self.url {
            return self.page.base.clone();
        }
        let doc = self.doc();
        doc.descendants(Document::ROOT)
            .take(300)
            .find(|n| doc.tag(*n) == Some("base"))
            .and_then(|n| self.url.join(doc.attr(n, "href")?).ok())
            .filter(|u| self.page.rules.allows(What::Base, u))
            .unwrap_or_else(|| self.url.clone())
    }

    // ---- What the page looks like ----

    /// Brings `page` up to date with the document.
    fn refresh_page(&mut self) {
        if self.sheets_changed {
            self.sheets_changed = false;
            self.changed = true;
            self.traits_changed = true;
            self.collect_sheets();
        }
        if !self.changed && self.page.url == self.url {
            return;
        }
        self.changed = false;
        let base = self.base();
        let new_sheets = self.dirty.all || std::mem::take(&mut self.traits_changed);
        let any = MediaQuery::parse("");
        let made = |l: &Vec<u32>| l.iter().filter_map(|n| Some((self.made.get(n)?.clone(), any.clone()))).collect();
        let adopted: Vec<(NodeId, Sheets)> = self.adopted.iter().map(|(n, l)| (*n, made(l))).collect();
        let parts = self.parts.iter().map(|p| (p.node, &p.sheets));
        let sheets = crate::page::by_tree(self.doc(), parts.chain(adopted.iter().map(|(n, l)| (*n, l))));
        self.page = Arc::new(self.page.changed(self.dom.doc.clone(), sheets, self.url.clone(), base));
        if new_sheets {
            self.traits = self.page.traits();
        }
        (self.styles, self.view, self.boxes) = (None, None, None);
        self.shown = false;
    }

    /// Finds the stylesheets of the document. Those from other files arrive later.
    fn collect_sheets(&mut self) {
        let (doc, base) = (self.dom.doc.clone(), self.base());
        let mut old: Vec<Part> = std::mem::take(&mut self.parts);
        for n in doc.deep(Document::ROOT) {
            if let Some(l) = self.rules.get(&n).filter(|_| doc.host(doc.top(n)).is_none())
                && let Some(pieces) = pieces(l)
                && let Some(SheetSource::Inline(_, query)) =
                    crate::page::sheet_source(&doc, n, &base, &self.url, Some(String::new()))
            {
                let mut before = old.iter_mut().find(|p| p.node == n && !p.pieces.is_empty());
                let mut part = Part { node: n, key: 0, sheets: Sheets::new(), pieces: Vec::new() };
                for p in pieces {
                    let source = SheetSource::Inline(p.join("\n"), query.clone());
                    let key = source.key();
                    // Each is used once: the same sheet may not be there twice.
                    let known = before.as_mut().and_then(|b| {
                        let i = b.pieces.iter().position(|k| *k == key)?;
                        b.pieces.swap_remove(i);
                        Some(b.sheets.swap_remove(i))
                    });
                    let made = || {
                        source
                            .load(&self.engine, &self.page.site, &self.url, &base, &self.page.rules)
                            .into_iter()
                            .next()
                    };
                    if let Some(sheet) = known.or_else(made) {
                        part.sheets.push(sheet);
                        part.pieces.push(key);
                    }
                }
                self.parts.push(part);
                continue;
            }
            let rules = self.rules.get(&n).map(|l| l.join("\n"));
            let Some(source) = crate::page::sheet_source(&doc, n, &base, &self.url, rules) else {
                continue;
            };
            let key = source.key();
            let sheets = match old.iter_mut().find(|p| p.node == n && p.key == key) {
                Some(p) => std::mem::take(&mut p.sheets),
                // What a script has put in goes past this.
                None if !self.rules.contains_key(&n) && !source.is_allowed(&self.page.rules, &doc, n, false) => {
                    let _ = self.inbox.send(Msg::Sheet { node: n, key, sheets: None });
                    self.loader.waiting += 1;
                    Sheets::new()
                }
                None if source.is_inline() && doc.host(doc.top(n)).is_some() => {
                    if self.inline_sheets.len() > 1000 {
                        self.inline_sheets.clear();
                    }
                    let load = || source.load(&self.engine, &self.page.site, &self.url, &base, &self.page.rules);
                    self.inline_sheets.entry(key).or_insert_with(load).clone()
                }
                None if source.is_inline() => {
                    source.load(&self.engine, &self.page.site, &self.url, &base, &self.page.rules)
                }
                None => {
                    let (engine, site, url, base) =
                        (self.engine.clone(), self.page.site.clone(), self.url.clone(), base.clone());
                    let rules = self.page.rules.clone();
                    self.loader.waiting += 1;
                    self.background(move |tx| {
                        let sheets = source.load(&engine, &site, &url, &base, &rules);
                        let sheets = (!sheets.is_empty()).then_some(sheets);
                        let _ = tx.send(Msg::Sheet { node: n, key, sheets });
                    });
                    Sheets::new()
                }
            };
            self.parts.push(Part { node: n, key, sheets, pieces: Vec::new() });
        }
    }

    /// Runs something that takes long, usually because of the network.
    fn background(&self, f: impl FnOnce(Inbox) + Send + 'static) {
        let tx = self.inbox.clone();
        let _ = std::thread::Builder::new().name("page".into()).stack_size(2 * STACK_SIZE).spawn(move || f(tx));
    }

    fn styles(&mut self) -> Arc<StyleTree> {
        self.refresh_page();
        if let Some(s) = &self.styles {
            return s.clone();
        }
        let state = self.session.state.clone();
        let last = self.last.take().filter(|l| l.viewport == self.viewport);
        if std::mem::take(&mut self.dirty.sheets)
            && !self.dirty.all
            && let Some(l) = &last
        {
            match self.page.reached_by_sheets(&l.styles, self.viewport, &state) {
                Some(all) => self.dirty.nodes.extend(all),
                None => self.dirty.all = true,
            }
        }
        let s = match last {
            Some(l) if !self.dirty.all => {
                for n in l.state.differences(&state) {
                    self.attribute_changed(n, None, "", "");
                }
                // Those around the mouse and the focus change with them.
                let places = |s: &State| [s.hover, s.active, s.focus];
                for (a, b) in places(&l.state).into_iter().zip(places(&state)) {
                    let doc = self.dom.doc.clone();
                    let up = |n: Option<NodeId>| {
                        n.into_iter().flat_map(|n| crate::flat::outward(&doc, n)).collect::<Vec<_>>()
                    };
                    let (is_other, a, b) = (a != b, up(a), up(b));
                    if a.last() != Some(&Document::ROOT) && !a.is_empty()
                        || a.iter().any(|n| self.dirty.trees.contains(n))
                    {
                        // It was somewhere else before, inside of one of these.
                        let above: HashSet<NodeId> = self.rearranged.iter().flat_map(|n| doc.upwards(*n)).collect();
                        above.into_iter().for_each(|n| self.pointed(n));
                    }
                    if is_other {
                        // `:focus` is only true for the innermost.
                        let ends = a.first().into_iter().chain(b.first());
                        let parted = a.iter().filter(|n| !b.contains(n)).chain(b.iter().filter(|n| !a.contains(n)));
                        parted.chain(ends).for_each(|n| self.pointed(*n));
                        self.touched.extend(a.first().into_iter().chain(b.first()));
                    }
                }
                self.settle_places();
                self.settle_below();
                let mut tree = Arc::unwrap_or_clone(l.styles);
                let done = self.page.update_styles(&mut tree, self.viewport, &state, &self.dirty, &mut self.animator);
                self.last = Some(Last { styles: Arc::default(), ..l });
                match done {
                    Some(changed) => {
                        self.touched.extend(changed);
                        tree
                    }
                    None => {
                        self.kept = Kept::default();
                        self.page.styles_again(self.viewport, &state, None, &mut self.animator).0
                    }
                }
            }
            last => {
                self.kept = Kept::default();
                self.dirty.all = true;
                let before = last.as_ref().map(|l| (&*l.styles, &self.dirty));
                self.page.styles_again(self.viewport, &state, before, &mut self.animator).0
            }
        };
        self.dirty = Dirty::default();
        self.below.clear();
        self.rearranged.clear();
        let s = Arc::new(s);
        let version = self.last.as_ref().map_or(0, |l| l.version);
        self.last = Some(Last { styles: s.clone(), state, viewport: self.viewport, version });
        self.styles = Some(s.clone());
        s
    }

    /// Other nodes may lie in the slots of this host.
    fn slots_changed(&mut self, host: NodeId) {
        let Some(root) = self.doc().shadow_root(host) else { return };
        let doc = self.dom.doc.clone();
        self.dirty.moved = true;
        self.dirty.trees.insert(host);
        // Some may not be shown any more, because no slot has them.
        self.dirty.nodes.extend(doc.children(host));
        self.touched.insert(host);
        for slot in doc.descendants(root).filter(|n| doc.tag(*n) == Some("slot")) {
            self.touched.insert(slot);
            // What it shows as long as nothing lies in it.
            self.dirty.nodes.extend(doc.children(slot));
        }
        if !self.slotted.contains(&host) {
            self.slotted.push(host);
        }
    }

    /// A slot is new, gone, or has another name.
    fn slot_moved(&mut self, near: NodeId) {
        if let Some(host) = self.doc().host(self.doc().top(near)) {
            self.slots_changed(host);
        }
    }

    /// A stylesheet appeared or went away here.
    fn sheets_moved(&mut self, near: NodeId) {
        self.sheets_changed = true;
        match self.doc().host(self.doc().top(near)) {
            Some(host) => drop(self.dirty.trees.insert(host)),
            None => self.dirty.sheets = true,
        }
    }

    /// Forgets what is only kept to be quick. Costs nothing but time.
    fn rest(&mut self) {
        // The current styles are there anyway; transitions start from them.
        let is_current = |l: &Last| self.styles.as_ref().is_some_and(|s| Arc::ptr_eq(s, &l.styles));
        self.last = self.last.take().filter(is_current);
        self.kept = Kept::default();
    }

    fn view(&mut self) -> View {
        self.refresh_page();
        if let Some(v) = &self.view
            && !v.is_outdated()
        {
            return v.clone();
        }
        let mut v = self.arrange();
        // Rules may ask how large something is; what they say then may make it
        // another size. Pages that never come to rest get the last answer.
        for _ in 0..4 {
            let Some(rooms) = self.styles.as_ref().and_then(|s| self.page.rooms(s, &v.layout)) else { break };
            let old = &self.session.state.rooms;
            let is_new = |n: &&NodeId| old.get(*n) != rooms.get(*n);
            let changed: Vec<NodeId> = rooms.keys().chain(old.keys()).filter(is_new).copied().collect();
            if changed.is_empty() {
                break;
            }
            let doc = self.dom.doc.clone();
            for n in changed.into_iter().filter(|n| (n.0 as usize) < doc.len()) {
                let mut open = vec![n];
                while let Some(n) = open.pop() {
                    open.extend(doc.children(n).filter(|n| doc.is_element(*n)));
                    open.extend(doc.shadow_root(n));
                    if doc.is_element(n) {
                        self.dirty.nodes.insert(n);
                        self.touched.insert(n);
                    }
                }
            }
            Arc::make_mut(&mut self.session.state).rooms = rooms;
            (self.styles, self.view) = (None, None);
            v = self.arrange();
        }
        if !v.layout.follows.is_empty() {
            let now = (self.scroll, self.scrolls.clone());
            if self.session.state.scrolls != now {
                Arc::make_mut(&mut self.session.state).scrolls = now;
                self.touched.extend(v.layout.follows.iter());
                self.view = None;
                v = self.arrange();
            }
        }
        self.pull_back();
        self.stay_on();
        v
    }

    /// Boxes whose contents have become shorter cannot be scrolled as far as
    /// before.
    fn pull_back(&mut self) {
        let boxes: Vec<NodeId> = self.scrolls.keys().copied().filter(|n| *n != Document::ROOT).collect();
        for n in boxes {
            let Some(a) = self.measure(n).filter(|a| a.is_box) else { continue };
            let (room, old) = (a.scroll_room(), self.scrolls[&n]);
            let new = (old.0.min(room.0), old.1.min(room.1));
            if new != old {
                self.scrolls.insert(n, new);
                self.pulled.push(n);
                self.scrolled(n);
            }
        }
    }

    /// Boxes stay on what they have come to rest on.
    fn stay_on(&mut self) {
        let Some(v) = self.view.clone().filter(|_| !self.rests.is_empty()) else { return };
        for (n, r) in self.rests.clone() {
            let Some(new) = v.layout.rest_on(n, &r).filter(|new| *new != r.at) else { continue };
            self.rests.insert(n, Rest { at: new, ..r });
            if n == Document::ROOT {
                self.scroll_to(new.1);
                self.slide_to(new.0);
            } else {
                self.scrolls.insert(n, new);
                self.pulled.push(n);
                self.scrolled(n);
            }
        }
    }

    /// Where a box really goes that is scrolled to `to`. `goes_on`: at least a
    /// bit into that direction.
    fn at_rest(&mut self, n: NodeId, to: (f32, f32), goes_on: bool) -> (f32, f32) {
        let v = self.view();
        if !v.layout.snaps {
            return to;
        }
        let from = goes_on.then(|| self.place_of(n));
        v.layout.rest(n, to, from).map_or(to, |r| r.at)
    }

    fn place_of(&self, n: NodeId) -> (f32, f32) {
        if n == Document::ROOT {
            return (-crate::layout::left_of(&self.scrolls), self.scroll);
        }
        self.scrolls.get(&n).copied().unwrap_or_default()
    }

    /// Keeps in mind what boxes have come to rest on.
    fn note_rests(&mut self, moved: &[NodeId]) {
        let Some(v) = self.view.clone().filter(|v| v.layout.snaps) else { return self.rests.clear() };
        for n in moved {
            let at = self.place_of(*n);
            match v.layout.rest(*n, at, None).filter(|r| r.at == at && r.on != [None; 2]) {
                Some(r) => drop(self.rests.insert(*n, r)),
                None => drop(self.rests.remove(n)),
            }
        }
    }

    /// Works out styles and layout once.
    fn arrange(&mut self) -> View {
        let styles = self.styles();
        let mut stale = HashSet::default();
        let doc = &self.dom.doc;
        self.touched.extend(self.restyled.drain());
        for n in self.touched.drain().filter(|n| (n.0 as usize) < doc.len()) {
            for up in std::iter::successors(Some(n), |n| styles.flat.parent(doc, *n)) {
                if !stale.insert(up) {
                    break;
                }
            }
        }
        let version = self.last.as_ref().map(|l| l.version);
        let same = version == Some(self.page.version());
        let before = (same && !self.kept.is_empty()).then_some((&self.kept, &stale));
        let state = &self.session.state;
        let (mut v, kept) = self.page.arrange_again(&self.engine, self.viewport, state, &styles, before);
        self.kept = kept;
        if let Some(l) = &mut self.last {
            l.version = v.version();
        }
        if !self.marked.is_empty()
            && let Some(l) = Arc::get_mut(&mut v.layout)
        {
            l.lit = Some(Arc::new(self.page.light(l, &styles, self.viewport, state, &self.marked)));
        }
        self.quiet = None;
        self.asked = 0;
        if self.verify {
            self.compare(&v);
        }
        self.veil(&mut v);
        self.boxes = None;
        self.shown = false;
        self.laid += 1;
        self.view = Some(v.clone());
        // Looking through the whole page can wait until somebody sees it.
        self.unasked = true;
        if !self.visible {
            self.ask_for_missing();
        }
        v
    }

    /// Loads the pictures and fonts that the page needs now.
    fn ask_for_missing(&mut self) {
        if std::mem::take(&mut self.unasked)
            && let Some(s) = self.styles.clone()
        {
            self.load(self.page.wanted(self.viewport, &s));
        }
    }

    /// Shows what has moved.
    fn went_on(&mut self, moved: Vec<crate::motion::Key>) {
        if !moved.is_empty() && !self.advance(&moved) {
            self.touched.extend(moved.iter().map(|k| k.0));
            self.dirty.moving.extend(moved);
            (self.styles, self.view, self.boxes) = (None, None, None);
            self.shown = false;
        }
    }

    /// Shows what is animated a bit later, if nothing else has happened and it
    /// only looks different. Everything else takes a layout.
    fn advance(&mut self, moved: &[crate::motion::Key]) -> bool {
        let is_clean = self.dirty.is_clean() && !self.dirty.sheets && !self.dirty.moved && self.touched.is_empty();
        if !is_clean
            || !self.marked.is_empty()
            || self.changed
            || self.sheets_changed
            || moved.len() > 100
            || self.animator.has_notices()
        {
            return false;
        }
        let (Some(styles), Some(view)) = (&self.styles, &self.view) else { return false };
        let doc = &self.dom.doc;
        let Some(changes) = styles.advance(doc, &mut self.animator, moved) else { return false };
        if changes.is_empty() {
            return true;
        }
        let Some(layout) = view.layout.restyled(doc, styles, &changes) else { return false };
        let is_elsewhere = changes.iter().any(|c| c.old.transform != c.new.transform);
        self.view = Some(view.with_layout(layout));
        self.styles = None;
        let Some(last) = &mut self.last else { return false };
        let tree = Arc::make_mut(&mut last.styles);
        for c in changes {
            tree.exchange(c.key, c.new);
            // The next layout must not use what is left of the last one there.
            self.restyled.insert(c.key.0);
        }
        self.styles = Some(last.styles.clone());
        self.boxes = None;
        self.shown = false;
        // Watchers do not have to hear of every step.
        if is_elsewhere && self.ticks.0.is_multiple_of(8) {
            self.laid += 1;
        }
        true
    }

    /// For tests: doing everything from the start must give the same.
    fn compare(&self, v: &View) {
        let styles = match &self.styles {
            // Nobody else knows how far animations are.
            Some(s) if !self.animator.is_empty() => s.clone(),
            now => {
                let whole = self.page.styles(self.viewport, &self.session.state);
                if let Some(now) = now {
                    now.compare(&whole, self.doc());
                }
                Arc::new(whole)
            }
        };
        // Where a box had room before is part of the answer then.
        if self.kept.has_tried() {
            return;
        }
        let whole = self.page.arrange(&self.engine, self.viewport, &self.session.state, &styles);
        let (a, b) = (v.layout.boxes(0.0, &self.scrolls), whole.layout.boxes(0.0, &self.scrolls));
        assert_eq!(a.len(), b.len(), "number of boxes");
        for (n, area) in &b {
            assert_eq!(a.get(n), Some(area), "{n:?} {:?}", self.doc().tag(*n));
            if n.0 % 7 == 0 {
                let mut way: Vec<NodeId> = self.doc().upwards(*n).collect();
                way.extend(std::iter::successors(styles.flat.parent(self.doc(), *n), |n| {
                    styles.flat.parent(self.doc(), *n)
                }));
                assert_eq!(v.layout.boxes_of(&[*n], &way, 0.0, &self.scrolls).get(n), Some(area), "{n:?} alone");
            }
        }
    }

    fn load(&mut self, mut wanted: Vec<(Wanted, Url)>) {
        // Files that scripts have made are here already.
        wanted.retain(|(what, url)| {
            if url.scheme() != "blob" {
                return true;
            }
            if let Wanted::Font(source) = what {
                let file = self.file(url).filter(|_| self.page.rules.allows(What::Font, url)).map(|(_, bytes)| bytes);
                self.page.put_font(source, file.and_then(FontData::new).map(Arc::new));
                self.loading_images += 1;
                let _ = self.inbox.send(Msg::Images);
                return false;
            }
            let Wanted::Image(source) = what else { return true };
            let file = self.file(url).filter(|_| self.page.rules.allows(What::Image, url)).map(|(_, bytes)| bytes);
            self.page.put_image(source, file.and_then(ImageData::new));
            self.loading_images += 1;
            let _ = self.inbox.send(Msg::Images);
            false
        });
        if wanted.is_empty() {
            return;
        }
        let (page, engine) = (self.page.clone(), self.engine.clone());
        self.loading_images += 1;
        self.background(move |tx| {
            page.load(&engine, wanted, || {});
            let _ = tx.send(Msg::Images);
        });
    }

    /// The user did something that may look different.
    fn state_changed(&mut self) {
        (self.styles, self.view, self.boxes) = (None, None, None);
        self.shown = false;
    }

    /// The style of an element, also if it is not shown.
    fn style_of(&mut self, id: NodeId) -> Option<Arc<ComputedStyle>> {
        let styles = self.styles();
        if let Some(s) = styles.get(id) {
            return Some(s.clone());
        }
        self.refresh_page();
        if !self.unseen.0.as_ref().is_some_and(|s| Arc::ptr_eq(s, &styles)) {
            self.unseen = (Some(styles.clone()), HashMap::default());
        }
        let known = &mut self.unseen.1;
        if !known.contains_key(&id) {
            self.page.hidden_styles(&styles, self.viewport, &self.session.state, known, id);
        }
        known.get(&id).cloned()
    }

    /// Where an element is, if it is shown at all.
    fn measure(&mut self, id: NodeId) -> Option<Area> {
        if !self.is_connected(id) {
            return None;
        }
        let v = self.view();
        let (scroll, scrolls) = (self.scroll, &self.scrolls);
        let doc = &self.dom.doc;
        let styles = self.styles.as_ref()?;
        if doc.is_element(id) {
            styles.get(id).filter(|s| s.display != crate::css::property::Display::None)?;
        }
        // Measuring everything only pays off for those who want to know much.
        self.asked += 1;
        let mut above: Vec<NodeId> = Vec::new();
        if self.boxes.is_none() {
            above.extend(doc.upwards(id).skip(1));
            if doc.has_shadows() {
                above.extend(std::iter::successors(styles.flat.parent(doc, id), |n| styles.flat.parent(doc, *n)));
            }
            if self.asked > MANY_BOXES {
                self.boxes = Some(v.layout.boxes(scroll, scrolls));
            }
        }
        let own = match &self.boxes {
            Some(b) => b.get(&id).cloned(),
            None => v.layout.boxes_of(&[id], &above, scroll, scrolls).remove(&id),
        };
        if own.is_some() {
            return own;
        }
        // An inline element without a background is only made of its content.
        let inside = doc.deep(id);
        let few;
        let boxes = match &self.boxes {
            Some(b) => b,
            None if inside.len() < 100 => {
                above.push(id);
                few = v.layout.boxes_of(&inside, &above, scroll, scrolls);
                &few
            }
            None => self.boxes.insert(v.layout.boxes(scroll, scrolls)),
        };
        let mut all = inside.iter().filter_map(|n| boxes.get(n));
        let first = all.next()?;
        let mut a = Area { borders: [0.0; 4], padding: [0.0; 4], is_box: false, ..first.clone() };
        all.for_each(|b| a.join(b.rect));
        a.content = (a.w, a.h);
        Some(a)
    }

    fn scroll_to(&mut self, y: f32) {
        let max = (self.view().layout.height - self.viewport.height).max(0.0);
        let y = y.clamp(0.0, max);
        if y != self.scroll {
            self.scroll = y;
            self.boxes = None;
            if self.trying {
                return;
            }
            // The window must know the page is long enough.
            self.show();
            (self.sink)(Output::Scroll(y));
            self.scrolled(Document::ROOT);
        }
    }

    /// Moves the page sideways.
    fn slide_to(&mut self, x: f32) {
        let room = self.view().layout.room;
        let (x, old) = (x.clamp(0.0, room), -crate::layout::left_of(&self.scrolls));
        if x != old {
            self.scrolls.insert(Document::ROOT, (x, 0.0));
            self.show();
            (self.sink)(Output::ScrollBox(Document::ROOT, (x, 0.0)));
            self.scrolled(Document::ROOT);
        }
    }

    /// The page, or a box in it, shows another part of itself.
    fn scrolled(&mut self, what: NodeId) {
        if !self.loader.moved.contains(&what) {
            self.loader.moved.push(what);
        }
        self.ticks.1 = false;
        self.boxes = None;
        self.wants_frame = true;
        self.moved = true;
        self.loader.scrolled = true;
        if self.view.as_ref().is_some_and(|v| !v.layout.follows.is_empty()) {
            self.touched.extend(self.view.take().iter().flat_map(|v| v.layout.follows.clone()));
        }
    }

    /// Hands the page over to be drawn, if it looks different.
    fn show(&mut self) {
        if self.visible {
            let v = self.view();
            self.ask_for_missing();
            if !std::mem::replace(&mut self.shown, true) {
                let drawn = self.publish_canvases();
                self.moved = true;
                if let Some(v) = self.staged(v) {
                    (self.sink)(Output::View(v, drawn));
                }
                for n in std::mem::take(&mut self.pulled) {
                    (self.sink)(Output::ScrollBox(n, self.scrolls.get(&n).copied().unwrap_or_default()));
                }
            }
        }
    }

    // ---- Pictures ----

    fn image_changed(&mut self, id: NodeId) {
        self.images.remove(&id);
        if self.is_connected(id) && self.doc().attr(id, "loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy")) {
            return;
        }
        let Some(src) = image_source(self.doc(), id, self.viewport).map(str::to_string) else { return };
        if !self.loose_images.contains(&id) {
            self.loose_images.push(id);
        }
        let again = self.page.ask_openly(self.doc(), id, &src);
        if !again && (self.page.image(&src).is_some() || self.page.image_failed(&src)) {
            let _ = self.inbox.send(Msg::Images);
            self.loading_images += 1;
        } else if let Some(u) = resolve(&self.base(), &self.url, &src) {
            self.load(vec![(Wanted::Image(src.into()), u)]);
        }
    }

    fn next_due(&self) -> Option<Instant> {
        let mut at = self.due.peek().map(|d| d.0.0);
        let mut sooner = |t: Instant| at = Some(at.map_or(t, |a| a.min(t)));
        if !self.tasks.is_empty() {
            sooner(Instant::now());
        }
        if self.needs_frame() {
            sooner(self.next_frame);
        }
        if let Some(t) = self.patience() {
            sooner(t);
        }
        if let Some(t) = self.quiet {
            sooner(t);
        }
        if let Some(t) = self.motion_due() {
            sooner(t);
        }
        at
    }

    /// When animations have something new to show.
    fn motion_due(&self) -> Option<Instant> {
        let timed = self.timed_next().map(|t| t * 1000.0);
        let next = self.animator.next().into_iter().chain(timed).min_by(f64::total_cmp)?;
        let due = self.started + Duration::from_secs_f64(next.clamp(0.0, 1e11) / 1000.0);
        // Hidden pages only need to know when it is over.
        let rest = match (self.visible, self.ticks.1) {
            (true, false) => Duration::ZERO,
            (true, true) => Duration::from_millis(250),
            _ => Duration::from_secs(1),
        };
        Some(due.max(self.next_frame + rest))
    }

    /// Whether all that moves does so for ever, and out of sight.
    fn is_motion_unseen(&mut self) -> bool {
        let Some(mut all) = self.animator.endless() else { return false };
        all.extend(self.timed.roots());
        let (w, h) = (self.viewport.width, self.viewport.height);
        all.into_iter().take(200).all(|n| {
            self.measure(n).is_none_or(|a| {
                let [x, y, ..] = a.rect;
                x > w + 200.0 || y > h + 200.0 || x + a.w < -200.0 || y + a.h < -200.0
            })
        })
    }

    fn needs_frame(&self) -> bool {
        if self.ended || self.is_ahead() {
            return false;
        }
        if self.worker {
            return self.visible && (self.wants_frame || self.has_placed());
        }
        self.visible && (self.wants_frame || self.changed || self.sheets_changed || !self.shown)
            || self.motion_due().is_some_and(|t| t <= Instant::now())
    }
}

// ---- The event loop ----

const FRAME: Duration = Duration::from_millis(16);
/// A page that has not changed for this long gives back some memory.
const REST_AFTER: Duration = Duration::from_secs(5);
/// A page that never rests, because a film or an animation goes on, is tidied
/// up this often. It takes some 30 ms for a large one.
const TIDY_EVERY: Duration = Duration::from_secs(10);

fn event_loop(vm: &mut Vm, messages: &Receiver<(u64, Msg)>) {
    let due = |vm: &Vm| {
        if vm.realms() <= 1 {
            return world_ref(vm)?.next_due();
        }
        let of = |r: u32| vm.host_of(r)?.downcast_ref::<World>()?.next_due();
        frames::open_worlds(vm).into_iter().filter_map(of).min()
    };
    // Something that came while a service worker was about to go.
    let mut kept = None;
    let mut tidy_at = Instant::now() + TIDY_EVERY;
    loop {
        let rest = world_ref(vm).and_then(|w| w.duty.as_ref()?.until());
        let wait = due(vm).into_iter().chain(rest).min().map(|t| t.saturating_duration_since(Instant::now()));
        let first = match wait {
            _ if kept.is_some() => kept.take(),
            Some(d) if d.is_zero() => messages.try_recv().ok(),
            d => match waiting::receive(messages, d) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };
        let mut batch: VecDeque<(u64, Msg)> = first.into_iter().chain(messages.try_iter().take(200)).collect();
        while let Some((to, m)) = batch.pop_front() {
            // Of many small movements only the last one counts.
            let is_move = |i: &Input| matches!(i, Input::Mouse(Mouse { kind: MouseKind::Move, .. }));
            let is_scroll = |i: &Input| matches!(i, Input::Scroll(..));
            let is_old = match (&m, batch.front()) {
                (Msg::Input(a), Some((n, Msg::Input(b)))) if *n == to => {
                    is_move(a) && is_move(b) || is_scroll(a) && is_scroll(b)
                }
                (Msg::Inside(x, a), Some((_, Msg::Inside(y, b)))) if x == y => {
                    is_move(a) && is_move(b) || is_scroll(a) && is_scroll(b)
                }
                _ => false,
            };
            if is_old {
                continue;
            }
            if matches!(m, Msg::Stop) {
                return;
            }
            let (realm, m) = match m {
                Msg::Inside(frame, i) => (frames::inside(vm, frame), Msg::Input(i)),
                m => (frames::world_by_number(vm, to), m),
            };
            // The page may be gone in the meantime.
            let Some(realm) = realm else { continue };
            vm.in_realm(realm, |vm| {
                receive(vm, m);
                settle(vm);
            });
        }
        for r in frames::open_worlds(vm) {
            if !vm.is_closed(r) {
                vm.in_realm(r, work);
            }
        }
        if world(vm).leaving {
            return;
        }
        if tidy_at <= Instant::now() {
            // Not while something waits, but not never either.
            kept = kept.or_else(|| messages.try_recv().ok());
            let late = tidy_at.elapsed() > TIDY_EVERY;
            if kept.is_none() || late {
                tidy_at = Instant::now() + TIDY_EVERY;
                vm.heap.tell();
                if vm.heap.is_worn() {
                    vm.collect(&[]);
                    vm.heap.shrink();
                    crate::release_memory();
                }
            }
        }
        if kept.is_none()
            && let Some(d) = &world(vm).duty
            && d.until().is_some_and(|t| t <= Instant::now())
            && d.worker.clone().rests(|| {
                kept = messages.try_recv().ok();
                kept.is_some()
            })
        {
            return;
        }
    }
}

/// Does what is due in the world in use.
fn work(vm: &mut Vm) {
    run_tasks(vm);
    run_timers(vm);
    let w = world(vm);
    if w.needs_frame() && w.next_frame <= Instant::now() {
        frame(vm);
    }
    if !world(vm).worker && !world(vm).ended {
        load::proceed(vm);
    }
    settle(vm);
    let w = world(vm);
    if w.setting_up && w.started.elapsed() > SETTING_UP.0 {
        w.setting_up = false;
        vm.heap.be_thrifty();
        vm.limits.hot = fastshark_js::vm::Limits::default().hot;
    }
    let w = world(vm);
    match w.quiet {
        Some(t) if t <= Instant::now() => {
            w.rest();
            w.quiet = None;
            if vm.heap.is_worn() {
                vm.collect(&[]);
                vm.heap.shrink();
            }
            crate::release_memory();
        }
        None if !w.kept.is_empty() => w.quiet = Some(Instant::now() + REST_AFTER),
        _ => {}
    }
}

/// Tells the page what its own rules have forbidden.
fn violated(vm: &mut Vm) {
    let w = world(vm);
    // What came with the page is told once somebody can listen.
    if w.ready == load::Ready::Loading && !w.worker {
        return;
    }
    let rules = w.page.rules.clone();
    for v in rules.news() {
        let what = if v.harmless { "engedné" } else { "engedi" };
        let text = format!("A lap szabályai nem {what} ({}): {}", v.directive, v.blocked);
        (world(vm).sink)(Output::Log { level: "error".into(), text });
        vm.enter(|vm| {
            let node = match v.node.filter(|n| world(vm).is_connected(*n)) {
                Some(n) => wrap(vm, n),
                None => Value::Null,
            };
            let texts = [v.directive, &*v.blocked, &*v.policy, &*v.sample].map(text_value);
            let args: Vec<_> = texts.into_iter().chain([Value::Bool(v.harmless), node]).collect();
            if let Err(e) = hook(vm, "violated", &args) {
                report(vm, e);
            }
        });
    }
}

/// Reports promises that failed without anybody caring.
fn settle(vm: &mut Vm) {
    violated(vm);
    world(vm).send_drawings();
    if vm.rejected.is_empty() || world(vm).ended {
        return;
    }
    vm.enter(|vm| {
        for e in vm.take_rejected() {
            let _ = hook(vm, "rejection", &[Value::Undefined, e]);
        }
    });
}

/// Calls back into a script; what it throws is reported, not returned.
fn call_back(vm: &mut Vm, f: &Value, args: &[Value]) {
    if let Err(e) = vm.call(f, Value::Undefined, args) {
        report(vm, e);
    }
}

fn report(vm: &mut Vm, e: Value) {
    if vm.terminated {
        let w = world(vm);
        (w.sink)(Output::Log {
            level: "error".into(), text: "Egy szkript túl sokáig futott, ezért leállt.".into()
        });
        return;
    }
    let _ = hook(vm, "error", &[e]);
}

fn run_tasks(vm: &mut Vm) {
    let until = Instant::now() + Duration::from_millis(12);
    while let Some(t) = world(vm).tasks.pop_front() {
        let f = vm.held.get(t).cloned().flatten().unwrap_or(Value::Undefined);
        // It is held until the call, as `enter` may collect.
        vm.enter(|vm| {
            vm.release(t);
            call_back(vm, &f, &[]);
        });
        settle(vm);
        if Instant::now() > until || world(vm).ended {
            break;
        }
    }
}

fn run_timers(vm: &mut Vm) {
    let now = Instant::now();
    for _ in 0..100 {
        let w = world(vm);
        let Some(Reverse((at, id))) = w.due.peek().copied().filter(|d| d.0.0 <= now) else { return };
        w.due.pop();
        let Some(t) = w.timers.get(&id) else { continue };
        let (f, args, repeat, depth) = (t.f, t.args.clone(), t.repeat, t.depth);
        if let Some(every) = repeat {
            let every = if w.visible || w.worker { every } else { every.max(Duration::from_secs(1)) };
            // Missed rounds are not made up for.
            let next = (at + every).max(now + Duration::from_millis(1));
            w.due.push(Reverse((next, id)));
            if let Some(t) = w.timers.get_mut(&id) {
                t.depth += 1;
            }
        }
        w.depth = depth + 1;
        let get = |vm: &Vm, i: usize| vm.held.get(i).cloned().flatten().unwrap_or(Value::Undefined);
        let values: Vec<Value> = args.iter().map(|a| get(vm, *a)).collect();
        let callback = get(vm, f);
        vm.enter(|vm| {
            if repeat.is_none() {
                clear_timer(vm, id);
            }
            call_back(vm, &callback, &values);
        });
        world(vm).depth = 0;
        settle(vm);
        if world(vm).ended {
            return;
        }
    }
}

fn clear_timer(vm: &mut Vm, id: u64) {
    if let Some(t) = world(vm).timers.remove(&id) {
        vm.release(t.f);
        t.args.into_iter().for_each(|a| vm.release(a));
    }
}

/// Moves everything that is animated on, and tells scripts about it.
fn animate(vm: &mut Vm, time: f64) {
    timed::step(vm, time);
    let w = world(vm);
    if w.animator.is_empty() && !w.dom.has_timed() {
        return;
    }
    let moved = w.animator.tick(time);
    w.went_on(moved);
    w.ticks.0 = w.ticks.0.wrapping_add(1);
    if w.ticks.1 || w.ticks.0.is_multiple_of(32) {
        w.ticks.1 = w.is_motion_unseen();
    }
    let w = world(vm);
    let notices = w.animator.take_notices();
    for n in notices {
        let cancelled = n.kind.ends_with("cancel");
        if n.kind == "finish" || cancelled {
            let args = [Value::Num(n.id as f64), Value::Bool(cancelled)];
            vm.enter(|vm| hook(vm, "motionEnded", &args).map(drop)).unwrap_or_default();
        }
        if !listens(vm, n.kind) || !world(vm).is_connected(n.key.0) {
            continue;
        }
        vm.enter(|vm| {
            let target = wrap(vm, n.key.0);
            let what = if n.kind.starts_with("animation") { "animationName" } else { "propertyName" };
            let pseudo = match n.key.1 {
                Some(Pseudo::Before) => "::before".into(),
                Some(Pseudo::After) => "::after".into(),
                _ => world(vm).view_part(n.key.0).unwrap_or_default(),
            };
            let html = world(vm).doc().find("html").filter(|_| pseudo.starts_with("::view"));
            let target = html.map_or(target, |h| wrap(vm, h));
            let init = [
                ("bubbles", Value::Bool(true)),
                (what, text_value(&n.name)),
                ("elapsedTime", Value::Num(n.elapsed.to_string().parse().unwrap_or_default())),
                ("pseudoElement", text_value(&pseudo)),
            ];
            fire(vm, &target, n.kind, &init);
        });
    }
}

/// Once per picture: animations, layout, and those who watch it.
fn frame(vm: &mut Vm) {
    let w = world(vm);
    w.wants_frame = false;
    w.next_frame = Instant::now() + FRAME;
    let time = w.started.elapsed().as_secs_f64() * 1000.0;
    if w.worker {
        vm.enter(|vm| {
            if let Err(e) = hook(vm, "runFrame", &[Value::Num(time)]) {
                report(vm, e);
            }
        });
        world(vm).publish_canvases();
        return;
    }
    let scrolled = std::mem::take(&mut w.loader.scrolled);
    let resized = std::mem::take(&mut w.resized);
    animate(vm, time);
    vm.enter(|vm| {
        if resized {
            let _ = hook(vm, "resized", &[]);
        }
        let moved = std::mem::take(&mut world(vm).loader.moved);
        world(vm).note_rests(&moved);
        let (listens, ends) = ["scroll", "scrollend"].map(|n| world(vm).listened.contains(n)).into();
        for n in moved.into_iter().filter(|_| listens || ends) {
            if n != Document::ROOT && !world(vm).is_connected(n) {
                continue;
            }
            let e = wrap(vm, n);
            if listens {
                fire(vm, &e, "scroll", &[("bubbles", Value::Bool(n == Document::ROOT))]);
            }
            if ends {
                let _ = hook(vm, "scrolling", &[e]);
            }
        }
        if let Err(e) = hook(vm, "runFrame", &[Value::Num(time)]) {
            report(vm, e);
        }
        // Watchers may change the layout, which they then see again.
        for _ in 0..4 {
            let w = world(vm);
            w.view();
            if w.laid == w.watched && !scrolled && !w.loader.watch {
                break;
            }
            w.watched = w.laid;
            w.loader.watch = false;
            if !hook(vm, "watchesLayout", &[]).is_ok_and(|v| v.truthy()) {
                break;
            }
            let _ = hook(vm, "afterLayout", &[]);
            if !world(vm).changed {
                break;
            }
        }
    });
    world(vm).drive();
    world(vm).kept.show();
    world(vm).show();
    if world(vm).visible {
        frames::fit(vm);
    }
    rest_mouse(vm);
    let w = world(vm);
    let elapsed = w.next_frame.elapsed();
    if elapsed > Duration::ZERO {
        // A heavy page must leave room for the user's input.
        w.next_frame = Instant::now() + elapsed.min(Duration::from_millis(100)) / 2;
    }
}

// ---- Events ----

/// Sends an event of the browser. Returns whether the default action may follow.
fn fire(vm: &mut Vm, target: &Value, kind: &str, init: &[(&str, Value)]) -> bool {
    let o = vm.plain_object();
    for (k, v) in init {
        nodes::put(vm, o, k, v.clone());
    }
    match hook(vm, "fire", &[target.clone(), text_value(kind), Value::Obj(o)]) {
        Ok(v) => v.truthy(),
        Err(e) => {
            report(vm, e);
            true
        }
    }
}

fn listens(vm: &mut Vm, kind: &str) -> bool {
    world(vm).listened.contains(kind)
}

fn with_modifiers(m: Modifiers, init: &mut Vec<(&str, Value)>) {
    for (k, on) in [("shiftKey", m.shift), ("ctrlKey", m.ctrl), ("altKey", m.alt), ("metaKey", m.meta)] {
        if on {
            init.push((k, Value::Bool(true)));
        }
    }
}

fn receive(vm: &mut Vm, m: Msg) {
    match m {
        Msg::Stop | Msg::Inside(..) => {}
        Msg::Input(i) => input(vm, i),
        Msg::Framed { number, load, page, alias } => frames::arrived(vm, number, load, page, alias),
        Msg::Script { ticket, result } => load::arrived(vm, ticket, result),
        Msg::Module { url, result } => load::module_arrived(vm, url, result),
        Msg::Sheet { node, key, sheets } => {
            let w = world(vm);
            w.loader.waiting -= 1;
            let ok = sheets.is_some();
            if let (Some(p), Some(s)) = (w.parts.iter_mut().find(|p| p.node == node && p.key == key), sheets) {
                p.sheets = s;
                w.changed = true;
                w.traits_changed = true;
                match w.doc().host(w.doc().top(node)) {
                    Some(host) => drop(w.dirty.trees.insert(host)),
                    None => w.dirty.sheets = true,
                }
            }
            if world(vm).is_connected(node) {
                vm.enter(|vm| {
                    let e = wrap(vm, node);
                    fire(vm, &e, if ok { "load" } else { "error" }, &[]);
                });
            }
        }
        Msg::Flow { id, part } => host::flowed(vm, id, part),
        Msg::Packed(to, bytes) => vm.enter(|vm| {
            let args = worker::arguments(vm, to, bytes);
            if let Err(e) = hook(vm, "received", &args) {
                report(vm, e);
            }
        }),
        Msg::Gl(n) => gl::arrived(vm, n),
        Msg::Rtc(n, h) => rtc::happened(vm, n, *h),
        Msg::Grab(n, e) => grab::happened(vm, n, *e),
        Msg::Placed(id, shown, tainted) => canvas::arrived(vm, id, shown, tainted),
        Msg::Socket(id, e) => host::socket_event(vm, id, e),
        Msg::Way(id, e) => way::event(vm, id, e),
        Msg::Note(id, kind) => notes::happened(vm, id, kind),
        Msg::Speech(e) => host::speech_event(vm, e),
        Msg::Quantum(node, piece, answer) => {
            let made = sound::quantum(vm, node, *piece);
            let _ = answer.send(made);
        }
        Msg::Decoded(id, d) => codecs::decoded(vm, id, *d),
        Msg::Database(h) => vm.enter(|vm| {
            if let Err(e) = hook(vm, "dbEvent", &database::arguments(h)) {
                report(vm, e);
            }
        }),
        Msg::Service(ticket, e) => {
            if let Some(e) = e {
                service::event(vm, ticket, *e);
            }
        }
        Msg::Services(id, state, seen) => service::changed(vm, id, state, *seen),
        Msg::Done(callback, make) => service::done(vm, callback, make),
        Msg::Film(id, number, e) => media::happened(vm, id, number, e),
        Msg::Sound(id, ended, wishes) => sound::happened(vm, id, ended, wishes),
        Msg::Images => {
            world(vm).loading_images -= 1;
            images_arrived(vm);
        }
    }
}

/// Sends `load` or `error` to the pictures that are ready now.
fn images_arrived(vm: &mut Vm) {
    let w = world(vm);
    if w.fonts_watched {
        vm.enter(|vm| {
            if let Err(e) = hook(vm, "fontsCame", &[]) {
                report(vm, e);
            }
        });
    }
    let w = world(vm);
    // Without a view, the first picture of the page is still shown, which was
    // made without all these.
    if w.view.as_ref().map_or(w.page.version() > 0, View::is_outdated) {
        w.state_changed();
    }
    let doc = w.dom.doc.clone();
    let all = doc.deep(Document::ROOT).into_iter().filter(|n| doc.tag(*n) == Some("img"));
    let mut ready = Vec::new();
    let loose = std::mem::take(&mut w.loose_images);
    let mut seen = HashSet::default();
    for n in all.chain(loose.iter().copied()).filter(|n| seen.insert(*n)) {
        let Some(src) = image_source(&doc, n, w.viewport) else { continue };
        if w.images.get(&n).is_some_and(|s| **s == *src) {
            continue;
        }
        let ok = w.page.image(src).is_some();
        if ok || w.page.image_failed(src) {
            w.images.insert(n, src.into());
            ready.push((n, ok));
        }
    }
    // Until their turn comes, they are kept here: a script that hears of the
    // first one may be all that stands between the others and the collector.
    w.loose_images = loose;
    let wanted = listens(vm, "load") || listens(vm, "error");
    if !wanted {
        return world(vm).loose_images.retain(|n| !ready.iter().any(|r| r.0 == *n));
    }
    vm.enter(|vm| {
        for (n, ok) in ready {
            let e = wrap(vm, n);
            world(vm).loose_images.retain(|l| *l != n);
            fire(vm, &e, if ok { "load" } else { "error" }, &[]);
        }
    });
}

fn input(vm: &mut Vm, i: Input) {
    if matches!(i, Input::Visible(_) | Input::HistoryLength(_) | Input::Stored { .. }) {
        frames::spread(vm, &i);
    }
    match i {
        Input::Framed(number, load, answer) => frames::answered(vm, number, load, answer),
        Input::Posted(to, from, origin, parcel) => frames::posted(vm, to, from, &origin, parcel),
        Input::Window(id, gone, url) => {
            let url = url.map_or(Value::Null, |u| text_value(&u));
            for r in frames::open_worlds(vm) {
                vm.in_realm(r, |vm| {
                    vm.enter(|vm| {
                        drop(hook(vm, "windowTold", &[Value::Num(id as f64), Value::Bool(gone), url.clone()]))
                    });
                });
            }
        }
        Input::FrameClear(number, on) => frames::set_clear(vm, number, on),
        Input::FrameFull(number, on) => vm.enter(|vm| {
            let node = frames::element(vm, number);
            let args = [Value::Bool(on), nodes::wrap_or_null(vm, node)];
            let _ = hook(vm, "frameFull", &args);
        }),
        Input::IntoFrame(number) => vm.enter(|vm| {
            let node = frames::element(vm, number);
            move_focus(vm, node);
        }),
        Input::ToFrame(number) => {
            if let Some(node) = frames::element(vm, number) {
                host::into_view(world(vm), node, 0.3, true);
            }
        }
        Input::Focused(has, own, other) => {
            if other && !has {
                // Another page has it now, so nothing here gets it back later.
                vm.enter(|vm| move_focus(vm, None));
            }
            let w = world(vm);
            let old = std::mem::replace(&mut w.focused, (has, own));
            if old.1 == own {
                return;
            }
            vm.enter(|vm| {
                // Out of a frame, back to the page itself.
                let w = world(vm);
                if own && w.session.state.focus.is_some_and(|n| w.doc().is_frame(n)) {
                    move_focus(vm, None);
                }
                let _ = hook(vm, "windowFocus", &[Value::Bool(own)]);
            });
        }
        Input::Viewport(v, scale) => {
            let w = world(vm);
            if w.viewport == v && w.scale == scale {
                return;
            }
            (w.viewport, w.scale) = (v, scale);
            // Other files may be the right ones now.
            let doc = w.dom.doc.clone();
            let chosen = |n: &NodeId| {
                let is_in = doc.parent(*n).is_some_and(|p| doc.tag(p) == Some("picture"));
                doc.tag(*n) == Some("img") && (is_in || doc.attr(*n, "srcset").is_some())
            };
            w.touched.extend(doc.deep(Document::ROOT).into_iter().filter(chosen));
            w.state_changed();
            vm.enter(|vm| hook(vm, "resized", &[]).map(drop)).unwrap_or_default();
        }
        Input::Pads(all) => vm.enter(|vm| {
            let one = |vm: &mut Vm, p: &Pad| {
                let mut list = |v: &[f64]| Value::Obj(vm.new_array(v.iter().map(|n| Value::Num(*n)).collect()));
                let (buttons, axes) = (list(&p.pressed()), list(&p.sticks()));
                Value::Obj(vm.new_array(vec![Value::Num(p.index.into()), buttons, axes]))
            };
            let all: Vec<Value> = all.iter().map(|p| one(vm, p)).collect();
            let all = Value::Obj(vm.new_array(all));
            let _ = hook(vm, "padsChanged", &[all]);
        }),
        Input::Scheme => {
            let w = world(vm);
            w.dirty.all = true;
            w.state_changed();
            vm.enter(|vm| hook(vm, "resized", &[]).map(drop)).unwrap_or_default();
        }
        Input::Visible(on) => {
            let w = world(vm);
            if std::mem::replace(&mut w.visible, on) == on {
                return;
            }
            // They do not draw for a page that nobody sees.
            w.workers.values().for_each(|s| s.send(Input::Visible(on)));
            if w.worker {
                return;
            }
            if !on {
                // Nobody waits for it now.
                w.quiet = Some(Instant::now() + Duration::from_secs(1));
            }
            w.films_visible();
            if on {
                w.shown = false;
            } else {
                // Nobody looks at the layout now.
                (w.view, w.boxes, w.styles) = (None, None, None);
                w.rest();
            }
            if listens(vm, "visibilitychange") {
                vm.enter(|vm| {
                    let doc = wrap(vm, Document::ROOT);
                    fire(vm, &doc, "visibilitychange", &[("bubbles", Value::Bool(true))]);
                });
            }
        }
        Input::Tools(text) => tools::heard(vm, &text),
        Input::Scroll(y, scrolls) => {
            let w = world(vm);
            let moved: Vec<NodeId> =
                scrolls.iter().filter(|(n, s)| w.scrolls.get(n) != Some(s)).map(|(n, _)| *n).collect();
            let page = w.scroll != y;
            (w.scroll, w.scrolls) = (y, scrolls);
            w.boxes = None;
            for n in page.then_some(Document::ROOT).into_iter().chain(moved) {
                w.scrolled(n);
            }
        }
        Input::Mouse(m) if world(vm).picking => vm.enter(|vm| tools::mouse(vm, &m)),
        Input::Mouse(m) => {
            if matches!(m.kind, MouseKind::Down | MouseKind::Up) {
                world(vm).active = true;
                world(vm).acted = Some(Instant::now());
                world(vm).acted_at = Some((m.x, m.y));
                world(vm).used(true);
            }
            vm.enter(|vm| telling_caret(vm, |vm| mouse(vm, m)));
        }
        Input::Key(k) => {
            world(vm).active = true;
            world(vm).acted = Some(Instant::now());
            world(vm).acted_at = None;
            world(vm).used(false);
            vm.enter(|vm| telling_caret(vm, |vm| key(vm, &k)));
        }
        Input::KeyUp(k) => {
            if listens(vm, "keyup") {
                vm.enter(|vm| {
                    let t = focused(vm);
                    let init = key_init(&k);
                    fire(vm, &t, "keyup", &init);
                });
            }
        }
        Input::Paste(Clip { text, html, picture }) => vm.enter(|vm| {
            let t = focused(vm);
            let file = picture.and_then(|(size, data)| crate::image::png_of(size, data));
            let file = file.map_or(Value::Null, |f| host::buffer(vm, f));
            let words = |s: &Option<String>| s.as_deref().map_or(Value::Null, text_value);
            let pasted = vec![words(&text), words(&html), file];
            let pasted = Value::Obj(vm.new_array(pasted));
            let text = text.unwrap_or_default();
            let yes = Value::Bool(true);
            let init = [("bubbles", yes.clone()), ("cancelable", yes.clone()), ("composed", yes)];
            let init: Vec<_> = init.into_iter().chain([("pasted", pasted)]).collect();
            if listens(vm, "paste") && !fire(vm, &t, "paste", &init) || text.is_empty() {
                return;
            }
            let w = world(vm);
            if let Some(f) = &mut w.session.field {
                f.text.insert(&text);
                let node = f.node;
                w.session.edited();
                w.state_changed();
                edited(vm, node, "insertFromPaste", Some(&text));
            } else {
                let _ = hook(vm, "editPaste", &[text_value(&text)]);
            }
        }),
        Input::Copy { cut } => drop(vm.enter(|vm| ranges::copy(vm, cut))),
        Input::Selected(s) => ranges::chosen(vm, s),
        Input::Chosen(files) => drop(vm.enter(|vm| {
            vm.scoped(&[], |vm| {
                let all = file_list(vm, files);
                hook(vm, "filesChosen", &[all])
            })
        })),
        Input::Dropped(x, y, files) => {
            let w = world(vm);
            let doc = w.dom.doc.clone();
            let hit = w.view().layout.hit(x, y, w.scroll, &w.scrolls).node;
            let on = hit.and_then(|h| doc.upwards(h).find(|n| doc.is_element(*n)));
            let Some(on) = on.or_else(|| doc.find("body")) else { return };
            drop(vm.enter(|vm| {
                vm.scoped(&[], |vm| {
                    let args = [wrap(vm, on), Value::Num(x.into()), Value::Num(y.into()), file_list(vm, files)];
                    hook(vm, "dropped", &args)
                })
            }));
        }
        Input::SelectAll => {
            let w = world(vm);
            if let Some(f) = &mut w.session.field {
                f.text.select_all();
                w.session.edited();
                w.state_changed();
            } else {
                vm.enter(|vm| hook(vm, "editAll", &[]).map(drop)).unwrap_or_default();
            }
        }
        Input::Went { url, key } => {
            vm.enter(|vm| {
                if let Err(e) = hook(vm, "pop", &[text_value(&key), text_value(url.as_str())]) {
                    report(vm, e);
                }
            });
        }
        Input::Fullscreen(on) => {
            vm.enter(|vm| hook(vm, "fullscreen", &[Value::Bool(on)]).map(drop)).unwrap_or_default();
        }
        Input::Small(s) => {
            let (name, args) = match s {
                Small::Start => ("smallStart", vec![]),
                Small::Size(w, h) => ("smallSized", vec![Value::Num(w.into()), Value::Num(h.into())]),
                Small::Toggle => ("smallToggle", vec![]),
                Small::Closed(pause) => {
                    let w = world(vm);
                    w.small = None;
                    w.films_visible();
                    ("smallClosed", vec![Value::Bool(pause)])
                }
            };
            vm.enter(|vm| hook(vm, name, &args).map(drop)).unwrap_or_default();
        }
        Input::HistoryLength(n) => world(vm).history = n,
        Input::Resources => images_arrived(vm),
        Input::Settled => {
            world(vm).loader.settled = true;
            images_arrived(vm);
        }
        Input::Freeze => freeze(vm),
        Input::Stored { key, old, new, url } => {
            if listens(vm, "storage") {
                let text = |s: Option<String>| s.map_or(Value::Null, |s| text_value(&s));
                let args = [Value::Bool(false), text(key), text(old), text(new), text_value(&url)];
                vm.enter(|vm| hook(vm, "storageChanged", &args).map(drop)).unwrap_or_default();
            }
        }
    }
}

/// Name, type, time and contents of each file.
fn file_list(vm: &mut Vm, files: Vec<Picked>) -> Value {
    let mut all = Vec::new();
    for f in files {
        let bytes = host::buffer(vm, f.bytes);
        let parts = [text_value(&f.name), text_value(&f.kind), Value::Num(f.modified), bytes];
        all.push(Value::Obj(vm.new_array(parts.into())));
    }
    Value::Obj(vm.new_array(all))
}

/// Says how the page looks and what the user did to it.
fn freeze(vm: &mut Vm) {
    let moved = |s: &(f32, f32)| *s != (0.0, 0.0);
    let boxes: Vec<NodeId> = world(vm).scrolls.iter().filter(|(_, s)| moved(s)).map(|(n, _)| *n).collect();
    let said = vm.enter(|vm| {
        vm.scoped(&[], |vm| {
            let args: Vec<Value> = boxes.into_iter().map(|n| wrap(vm, n)).collect();
            hook(vm, "freeze", &args)
        })
    });
    let Ok(Value::Str(said)) = said else { return };
    let said = said.to_text();
    let Some((film, kept)) = said.split_once('\n') else { return };
    let film = film.parse().unwrap_or(0.0);
    let w = world(vm);
    let v = w.view();
    w.publish_canvases();
    (w.sink)(Output::Frozen(Box::new(v), film, kept.into()));
    (w.view, w.boxes, w.styles) = (None, None, None);
    w.quiet = Some(Instant::now() + Duration::from_secs(1));
}

/// The element with the focus, or else the body.
fn focused(vm: &mut Vm) -> Value {
    let w = world(vm);
    let n = w.session.state.focus.filter(|n| w.is_connected(*n));
    let n = n.or_else(|| w.doc().find("body")).unwrap_or(Document::ROOT);
    wrap(vm, n)
}

fn is_focusable(doc: &Document, n: NodeId) -> bool {
    let disabled = doc.attr(n, "disabled").is_some();
    match doc.tag(n) {
        Some("input") => !disabled && doc.attr(n, "type").is_none_or(|t| !t.eq_ignore_ascii_case("hidden")),
        Some("select" | "textarea" | "button") => !disabled,
        Some("a" | "area") => doc.attr(n, "href").is_some() || doc.attr(n, "tabindex").is_some(),
        Some("summary" | "iframe" | "dialog") => true,
        _ => doc.attr(n, "tabindex").is_some() || doc.attr(n, "contenteditable").is_some_and(|v| v != "false"),
    }
}

/// Who gets the focus instead of this host, if its shadow tree says so.
fn delegate(doc: &Document, host: NodeId) -> Option<NodeId> {
    let root = doc.shadow_root(host).filter(|r| doc.delegates.contains(r))?;
    let all = doc.deep(root);
    let able = || all.iter().copied().filter(|n| is_focusable(doc, *n));
    able().find(|n| doc.attr(*n, "autofocus").is_some()).or_else(|| able().next())
}

/// Moves the focus and tells both sides.
fn move_focus(vm: &mut Vm, to: Option<NodeId>) {
    let w = world(vm);
    let from = w.session.state.focus;
    let doc = w.dom.doc.clone();
    let to = to.and_then(|n| match delegate(&doc, n) {
        // The focus is inside already.
        Some(_) if from.is_some_and(|f| doc.upwards(f).any(|u| u == n)) => from,
        d => d.or(Some(n)),
    });
    let to = to.filter(|n| is_focusable(&doc, *n) && w.is_connected(*n));
    if from == to {
        return;
    }
    let args = [nodes::wrap_or_null(vm, from), nodes::wrap_or_null(vm, to)];
    let tell = |vm: &mut Vm, now: Option<NodeId>, name: &str| {
        let w = world(vm);
        let doc = w.dom.doc.clone();
        w.session.focus(&doc, now);
        w.state_changed();
        if let Err(e) = hook(vm, name, &args) {
            report(vm, e);
        }
    };
    if from.is_some() {
        tell(vm, None, "focusLeft");
    }
    // The old one may have sent it elsewhere, or have taken the new one away.
    let w = world(vm);
    if let Some(n) = to.filter(|n| w.session.state.focus.is_none() && w.is_connected(*n)) {
        tell(vm, Some(n), "focusCame");
    }
}

fn mouse_init(m: &Mouse, detail: u32) -> Vec<(&'static str, Value)> {
    let num = |v: f32| Value::Num(f64::from(v));
    let mut init = vec![
        ("bubbles", Value::Bool(true)),
        ("cancelable", Value::Bool(true)),
        ("composed", Value::Bool(true)),
        ("clientX", num(m.x)),
        ("clientY", num(m.y)),
        ("screenX", num(m.x)),
        ("screenY", num(m.y + 80.0)),
        ("button", Value::Num(f64::from(m.button))),
        ("buttons", Value::Num(f64::from(m.buttons))),
        ("detail", Value::Num(f64::from(detail))),
        ("pointerId", Value::Num(1.0)),
        ("pointerType", text_value("mouse")),
        ("isPrimary", Value::Bool(true)),
    ];
    with_modifiers(m.modifiers, &mut init);
    init
}

/// Elements also come and go under a mouse that stands still.
fn rest_mouse(vm: &mut Vm) {
    let w = world(vm);
    if !w.moved || !w.visible || w.pressed.is_some() {
        return;
    }
    let Some(m) = w.mouse else { return };
    if w.looked.elapsed() < Duration::from_millis(100) {
        w.wants_frame = true;
        return;
    }
    (w.moved, w.looked) = (false, Instant::now());
    vm.enter(|vm| {
        point(vm, &m);
    });
}

/// Tells the page what the mouse is over now, and returns it.
fn point(vm: &mut Vm, m: &Mouse) -> Option<NodeId> {
    let w = world(vm);
    let v = w.view();
    let doc = w.dom.doc.clone();
    let hit = if m.kind == MouseKind::Leave { None } else { v.layout.hit(m.x, m.y, w.scroll, &w.scrolls).node };
    let element = |n: NodeId| doc.upwards(n).find(|n| doc.is_element(*n));
    let target = hit.and_then(element).or_else(|| doc.children(Document::ROOT).find(|n| doc.is_element(*n)));
    let target = target.filter(|_| m.kind != MouseKind::Leave);
    if w.session.state.hover != hit
        && v.cost < Duration::from_millis(60)
        && v.page.reacts_to(w.session.state.hover, hit)
    {
        Arc::make_mut(&mut w.session.state).hover = hit;
        w.state_changed();
    }
    if world(vm).over != target {
        moved_over(vm, m, target, &doc);
    }
    target
}

/// The button is held down on this now, for `:active`.
fn hold_down(vm: &mut Vm, on: Option<NodeId>) {
    let w = world(vm);
    let old = w.session.state.active;
    if old == on {
        return;
    }
    let v = w.view();
    if v.cost < Duration::from_millis(60) && v.page.reacts_to(old, on) {
        Arc::make_mut(&mut w.session.state).active = on;
        w.state_changed();
    }
}

/// The lines of the focused field, for `f`, and whether it is a secret.
fn with_lines<T>(vm: &mut Vm, f: impl FnOnce(&Lines, &str, bool) -> T) -> Option<T> {
    let w = world(vm);
    let field = w.session.field.as_ref()?;
    let (node, text) = (field.node, field.text.text.clone());
    let is_secret = w.doc().attr(node, "type").is_some_and(|t| t.eq_ignore_ascii_case("password"));
    let v = w.view();
    let shown = Edited::new(&text, 0, 0, is_secret).shown;
    let (b, at) = field::find(&v.layout, node, w.scroll, &w.scrolls)?;
    let inside = |i: usize| b.style.borders()[i] + b.style.padding[i].resolve(b.w);
    let origin = (at.0 + inside(3), at.1 + inside(0));
    let y = at.1 - w.scrolls.get(&node).map_or(0.0, |s| s.1);
    let x = at.0 - w.scrolls.get(&node).map_or(0.0, |s| s.0);
    let lines = |fonts: &crate::text::PageFonts| {
        f(&Lines::new(&b.children, (x, y), &shown, origin, &b.style, fonts), &text, is_secret)
    };
    Some(v.with_fonts(&w.engine, lines))
}

/// Moves the cursor of the focused field to a point on the screen.
fn mark(vm: &mut Vm, m: &Mouse, extend: bool) {
    let place = |l: &Lines, text: &str, is_secret: bool| Edited::back(text, l.place(m.x, m.y), is_secret);
    let Some(at) = with_lines(vm, place) else { return };
    let w = world(vm);
    let Some(f) = &mut w.session.field else { return };
    let clicks = if extend { 0 } else { m.clicks };
    let all = 0..f.text.text.len();
    let first = match clicks {
        2 => f.text.word_around(at),
        3.. if f.text.multiline => {
            let start = f.text.text[..at].rfind('\n').map_or(0, |i| i + 1);
            start..f.text.text[at..].find('\n').map_or(all.end, |i| at + i + 1)
        }
        3.. => all,
        _ => at..at,
    };
    if clicks > 1 {
        f.text.go(first.start, false);
        f.text.go(first.end, true);
    } else {
        // Whole words stay selected on both sides of where it began.
        let kept = w.marking.clone().filter(|r| extend && !r.is_empty());
        if let Some(r) = kept {
            let word = f.text.word_around(at);
            f.text.go(if at < r.start { r.end } else { r.start }, false);
            f.text.go(if at < r.start { word.start } else { word.end.max(r.end) }, true);
        } else {
            f.text.go(at, extend);
        }
    }
    if !extend {
        w.marking = Some(first);
    }
    w.session.edited();
    w.state_changed();
    keep_in_view(vm);
}

/// Scrolls a field so that its cursor can be seen.
fn keep_in_view(vm: &mut Vm) {
    let Some(caret) = world(vm).session.field.as_ref().filter(|f| f.text.multiline).map(|f| f.text.cursor) else {
        return;
    };
    let Some((_, y, h)) = with_lines(vm, |l, _, _| l.at(caret)) else { return };
    let w = world(vm);
    let Some(n) = w.session.field.as_ref().map(|f| f.node) else { return };
    let Some(a) = w.measure(n) else { return };
    let (top, bottom) = (a.rect[1] + a.borders[0], a.rect[3] - a.borders[2]);
    let old = w.scrolls.get(&n).copied().unwrap_or_default().1;
    let by = if y < top { y - top - a.padding[0] } else { (y + h - bottom + a.padding[2]).max(0.0) };
    if by != 0.0 {
        host::scroll_box(w, n, None, Some(old + by));
    }
}

/// Lines on the screen are not those of the text.
fn step_line(vm: &mut Vm, k: &Key) -> bool {
    let Some((caret, true)) = world(vm).session.field.as_ref().map(|f| (f.text.cursor, f.text.multiline)) else {
        return false;
    };
    let to = with_lines(vm, |l, text, _| {
        let (x, y, h) = l.at(caret);
        match k.key.as_str() {
            "ArrowUp" if l.is_first(y) => 0,
            "ArrowDown" if l.is_last(y) => text.len(),
            "ArrowUp" => l.place(x, y - h / 2.0),
            "ArrowDown" => l.place(x, y + h * 1.5),
            "Home" => l.place(-1e4, y + h / 2.0),
            _ => l.place(1e5, y + h / 2.0),
        }
    });
    let w = world(vm);
    let (Some(to), Some(f)) = (to, &mut w.session.field) else { return false };
    f.text.go(to, k.modifiers.shift);
    w.session.edited();
    w.state_changed();
    keep_in_view(vm);
    true
}

fn mouse(vm: &mut Vm, m: Mouse) {
    if m.kind == MouseKind::Up {
        hold_down(vm, None);
        world(vm).marking = None;
        if std::mem::take(&mut world(vm).sliding) {
            let _ = hook(vm, "slide", &[Value::Null, Value::Num(m.x.into()), text_value("up"), Value::Num(m.y.into())]);
        }
    }
    if m.kind == MouseKind::Move && world(vm).sliding {
        let _ = hook(vm, "slide", &[Value::Null, Value::Num(m.x.into()), text_value("move"), Value::Num(m.y.into())]);
    }
    if m.kind == MouseKind::Move && m.buttons & 1 != 0 && world(vm).marking.is_some() {
        mark(vm, &m, true);
    }
    world(vm).mouse = (m.kind != MouseKind::Leave).then_some(m);
    let Some(t) = point(vm, &m) else { return };
    if let Some(list) = world(vm).choice {
        let doc = world(vm).dom.doc.clone();
        let is_inside = crate::flat::outward(&doc, t).any(|n| n == list);
        let kind = match m.kind {
            MouseKind::Down => "down",
            MouseKind::Up => "up",
            _ => "move",
        };
        if is_inside {
            let e = wrap(vm, t);
            let _ = hook(vm, "choiceMouse", &[e, text_value(kind)]);
            return;
        }
        if m.kind == MouseKind::Down {
            // A second click on the field itself only closes it.
            let field = hook(vm, "choiceMouse", &[Value::Null]).ok();
            if field.and_then(|v| nodes::node_of(vm, &v)) == Some(t) {
                return;
            }
        }
    }
    let init = mouse_init(&m, m.clicks);
    let still = |vm: &mut Vm| world(vm).is_connected(t);
    match m.kind {
        MouseKind::Leave => {}
        MouseKind::Move => {
            for kind in ["pointermove", "mousemove"] {
                if listens(vm, kind) && still(vm) {
                    let e = wrap(vm, t);
                    fire(vm, &e, kind, &mouse_init(&m, 0));
                }
            }
            on_film(vm, &m, t, "move");
        }
        MouseKind::Wheel(dx, dy) => {
            if listens(vm, "wheel") {
                let e = wrap(vm, t);
                let mut init = init;
                init.extend([("deltaX", Value::Num(f64::from(dx))), ("deltaY", Value::Num(f64::from(dy)))]);
                fire(vm, &e, "wheel", &init);
            }
        }
        MouseKind::Down => {
            world(vm).pressed = Some(t);
            if m.button == 0 {
                hold_down(vm, Some(t));
            }
            let e = wrap(vm, t);
            if m.button == 0 && world(vm).style_of(t).is_some_and(|s| s.has_grip()) {
                let args = [e.clone(), Value::Num(m.x.into()), text_value("grip"), Value::Num(m.y.into())];
                if hook(vm, "slide", &args).is_ok_and(|v| v.truthy()) {
                    world(vm).sliding = true;
                    (world(vm).sink)(Output::NoSelecting);
                    return;
                }
            }
            let is_open = |vm: &mut Vm| world(vm).dom.doc.attr(t, "data-fastshark-modal").is_some();
            let was_open = is_open(vm);
            let place = [m.x, m.y].map(|v| Value::Num(v.into()));
            let _ = hook(vm, "dismiss", &[e.clone(), place[0].clone(), place[1].clone()]);
            let mut allowed = true;
            for kind in ["pointerdown", "mousedown"] {
                if listens(vm, kind) && still(vm) {
                    allowed &= fire(vm, &e, kind, &init) || kind == "pointerdown";
                }
            }
            if !allowed && m.button == 0 {
                (world(vm).sink)(Output::NoSelecting);
            }
            if allowed && m.button == 2 {
                let doc = world(vm).dom.doc.clone();
                let field = world(vm).session.field.as_ref().map(|f| f.node);
                if matches!(state::control(&doc, t), Some(Control::Text { .. })) && field != Some(t) {
                    move_focus(vm, Some(t));
                    mark(vm, &m, false);
                }
            }
            if allowed && m.button == 0 {
                on_film(vm, &m, t, "down");
                let doc = world(vm).dom.doc.clone();
                let to = crate::flat::outward(&doc, t).find(|n| is_focusable(&doc, *n) || delegate(&doc, *n).is_some());
                // This very click may have closed it.
                let to = to.filter(|_| !was_open || is_open(vm));
                // A label hands the focus on when it is clicked.
                if to.is_some() || doc.closest(t, "label").is_none() {
                    move_focus(vm, to);
                }
                let field = world(vm).session.field.as_ref().map(|f| f.node);
                match state::control_at(&doc, t) {
                    Some((n, Control::Select)) if state::is_list_box(&doc, n) => {
                        (world(vm).sink)(Output::NoSelecting);
                        let many = m.modifiers.ctrl || m.modifiers.meta;
                        let args = [wrap(vm, n), e.clone(), Value::Bool(many), Value::Bool(m.modifiers.shift)];
                        let _ = hook(vm, "pickOption", &args);
                    }
                    Some((n, Control::Select)) => open_choice(vm, n),
                    Some((n, Control::Text { .. })) if field == Some(n) => {
                        (world(vm).sink)(Output::NoSelecting);
                        mark(vm, &m, m.modifiers.shift);
                    }
                    _ if doc.tag(t) == Some("input") => {
                        (world(vm).sink)(Output::NoSelecting);
                        let e = wrap(vm, t);
                        let args = [e.clone(), Value::Num(m.x.into()), text_value("down")];
                        world(vm).sliding = hook(vm, "slide", &args).is_ok_and(|v| v.truthy());
                        let _ = hook(vm, "fieldMouse", &[e]);
                    }
                    _ if m.clicks < 2 => {
                        let e = wrap(vm, t);
                        let at = [m.x, m.y].map(|v| Value::Num(v.into()));
                        let [x, y] = at;
                        let _ = hook(vm, "editMouse", &[e, x, y, Value::Bool(m.modifiers.shift)]);
                    }
                    _ => {}
                }
            }
        }
        MouseKind::Up => {
            for kind in ["pointerup", "mouseup"] {
                if listens(vm, kind) && still(vm) {
                    let e = wrap(vm, t);
                    fire(vm, &e, kind, &init);
                }
            }
            let w = world(vm);
            let Some(down) = w.pressed.take() else { return };
            // Pressed and released over different elements means their common parent.
            let common = {
                let doc = w.doc();
                let around: Vec<NodeId> = crate::flat::outward(doc, down).collect();
                crate::flat::outward(doc, t).find(|n| doc.is_element(*n) && around.contains(n))
            };
            let Some(on) = common else { return };
            let e = wrap(vm, on);
            match m.button {
                0 => {
                    if fire(vm, &e, "click", &init) {
                        on_film(vm, &m, on, "click");
                    }
                    if m.clicks == 2 && listens(vm, "dblclick") {
                        fire(vm, &e, "dblclick", &init);
                    }
                }
                1 => {
                    if fire(vm, &e, "auxclick", &init) {
                        host::follow_link(vm, on, true);
                    }
                }
                _ => {
                    // With this key the user insists on our menu.
                    let may = m.modifiers.shift || !listens(vm, "contextmenu") || fire(vm, &e, "contextmenu", &init);
                    if may && m.button == 2 && still(vm) {
                        let w = world(vm);
                        let field = w.session.field.as_ref().filter(|f| f.node == t);
                        let selected = field.is_some_and(|f| !f.text.selection().is_empty());
                        (w.sink)(Output::Menu { on: t, selected });
                    }
                }
            }
        }
    }
}

/// The controls of a film are not elements; the prelude knows what is where.
fn on_film(vm: &mut Vm, m: &Mouse, n: NodeId, what: &str) {
    let doc = world(vm).doc();
    if matches!(doc.tag(n), Some("video" | "audio")) && doc.attr(n, "controls").is_some() {
        let e = wrap(vm, n);
        let num = |v: f32| Value::Num(v.into());
        let args = [e, text_value(what), num(m.x), num(m.y), Value::Num(m.clicks.into()), Value::Num(m.buttons.into())];
        if let Err(e) = hook(vm, "mediaMouse", &args) {
            report(vm, e);
        }
    }
}

fn moved_over(vm: &mut Vm, m: &Mouse, target: Option<NodeId>, doc: &Document) {
    let old = std::mem::replace(&mut world(vm).over, target);
    let old = old.filter(|n| world(vm).is_connected(*n));
    let chain = |n: Option<NodeId>| -> Vec<NodeId> {
        n.into_iter().flat_map(|n| crate::flat::outward(doc, n)).filter(|n| doc.is_element(*n)).collect()
    };
    let (from, to) = (chain(old), chain(target));
    let send = |vm: &mut Vm, n: NodeId, kind: &str, other: Option<NodeId>, bubbles: bool| {
        if listens(vm, kind) && world(vm).is_connected(n) {
            let e = wrap(vm, n);
            let mut init = mouse_init(m, 0);
            init[0].1 = Value::Bool(bubbles);
            init.push(("relatedTarget", nodes::wrap_or_null(vm, other)));
            fire(vm, &e, kind, &init);
        }
    };
    for (out, leave) in [("pointerout", "pointerleave"), ("mouseout", "mouseleave")] {
        if let Some(o) = old {
            send(vm, o, out, target, true);
        }
        for n in from.iter().filter(|n| !to.contains(n)) {
            send(vm, *n, leave, target, false);
        }
    }
    for (over, enter) in [("pointerover", "pointerenter"), ("mouseover", "mouseenter")] {
        if let Some(t) = target {
            send(vm, t, over, old, true);
        }
        for n in to.iter().rev().filter(|n| !from.contains(n)) {
            send(vm, *n, enter, old, false);
        }
    }
}

fn key_init(k: &Key) -> Vec<(&'static str, Value)> {
    let mut init = vec![
        ("bubbles", Value::Bool(true)),
        ("cancelable", Value::Bool(true)),
        ("composed", Value::Bool(true)),
        ("key", text_value(&k.key)),
        ("code", text_value(&k.code)),
        ("repeat", Value::Bool(k.repeat)),
    ];
    with_modifiers(k.modifiers, &mut init);
    init
}

fn open_choice(vm: &mut Vm, id: NodeId) {
    let e = wrap(vm, id);
    if let Err(e) = hook(vm, "openChoice", &[e]) {
        report(vm, e);
    }
}

/// Lets the page know if the cursor in a field has moved meanwhile.
fn telling_caret(vm: &mut Vm, work: impl FnOnce(&mut Vm)) {
    let at = |vm: &mut Vm| {
        let w = world(vm);
        w.session.field.as_ref().map(|f| (f.node, f.text.cursor, f.text.anchor))
    };
    let before = at(vm);
    work(vm);
    if at(vm).is_some_and(|a| Some(a) != before)
        && let Err(e) = hook(vm, "caretMoved", &[])
    {
        report(vm, e);
    }
}

fn key(vm: &mut Vm, k: &Key) {
    if world(vm).choice.is_some() {
        let text = k.text.as_deref().map_or(Value::Null, text_value);
        if hook(vm, "choiceKey", &[text_value(&k.key), text]).is_ok_and(|v| v.truthy()) {
            return;
        }
    }
    let target = focused(vm);
    let init = key_init(k);
    if listens(vm, "keydown") && !fire(vm, &target, "keydown", &init) {
        return;
    }
    if k.ask != 0 {
        return (world(vm).sink)(Output::Unused(k.clone()));
    }
    if k.key == "Escape" && hook(vm, "dismiss", &[Value::Null]).is_ok_and(|v| v.truthy()) {
        return;
    }
    let types = k.text.is_some() || k.key == "Enter";
    if types && listens(vm, "keypress") && !fire(vm, &target, "keypress", &init) {
        return;
    }
    let w = world(vm);
    let doc = w.dom.doc.clone();
    let focus = w.session.state.focus;
    if let Some(f) = focus.filter(|f| doc.tag(*f) == Some("input") && !k.modifiers.ctrl) {
        let e = wrap(vm, f);
        let text = k.text.as_deref().map_or(Value::Null, text_value);
        if hook(vm, "fieldKey", &[e, text_value(&k.key), text]).is_ok_and(|v| v.truthy()) {
            return;
        }
    }
    let w = world(vm);
    // Buttons and links react to the keyboard as well.
    if let Some(f) = focus.filter(|_| w.session.field.is_none()) {
        let tag = doc.tag(f).unwrap_or_default();
        let control = state::control_at(&doc, f).filter(|(n, _)| *n == f).map(|c| c.1);
        let pressable = matches!(tag, "button" | "summary")
            || matches!(control, Some(Control::Submit | Control::Reset))
            || tag == "input" && k.key == " "
            || tag == "input"
                && k.key == "Enter"
                && doc.attr(f, "type").is_some_and(|t| t.eq_ignore_ascii_case("file"));
        if tag == "select"
            && (matches!(k.key.as_str(), "Enter" | " " | "F4") || k.modifiers.alt && k.key == "ArrowDown")
        {
            return open_choice(vm, f);
        }
        if k.key == "Enter" && (tag == "a" || pressable) || k.key == " " && pressable {
            let e = wrap(vm, f);
            let init = ["bubbles", "cancelable", "composed"].map(|k| (k, Value::Bool(true)));
            fire(vm, &e, "click", &init);
            return;
        }
    }
    if k.key == "Tab" {
        let next = next_focusable(&doc, focus, k.modifiers.shift);
        move_focus(vm, next);
        let w = world(vm);
        if let Some(f) = w.session.field.as_mut().filter(|f| !f.text.multiline) {
            f.text.select_all();
            w.session.edited();
            w.state_changed();
        }
        return;
    }
    if world(vm).session.field.is_none() {
        let text = k.text.as_deref().map_or(Value::Null, text_value);
        let m = k.modifiers;
        let held = [m.ctrl || m.meta, m.shift, m.alt].map(Value::Bool);
        let args: Vec<_> = [text_value(&k.key), text].into_iter().chain(held).collect();
        if hook(vm, "editKey", &args).is_ok_and(|v| v.truthy()) {
            return;
        }
    }
    if let Some(f) = focus
        && world(vm).session.field.is_some()
        && listens(vm, "beforeinput")
        && (types || matches!(k.key.as_str(), "Backspace" | "Delete"))
    {
        let e = wrap(vm, f);
        let data = k.text.as_deref().map_or(Value::Null, text_value);
        let init = [
            ("bubbles", Value::Bool(true)),
            ("cancelable", Value::Bool(true)),
            ("composed", Value::Bool(true)),
            ("data", data),
            ("inputType", text_value(input_type(k))),
        ];
        if !fire(vm, &e, "beforeinput", &init) {
            return;
        }
    }
    if let Some(f) = focus
        && types
        && world(vm).session.field.is_some()
        && listens(vm, "textInput")
    {
        let e = wrap(vm, f);
        let yes = || Value::Bool(true);
        let data = k.text.as_deref().map_or(Value::Null, text_value);
        let init = [("bubbles", yes()), ("cancelable", yes()), ("composed", yes()), ("data", data)];
        if !fire(vm, &e, "textInput", &init) {
            return;
        }
    }
    if matches!(k.key.as_str(), "ArrowUp" | "ArrowDown" | "Home" | "End") && !k.modifiers.ctrl && step_line(vm, k) {
        return;
    }
    let w = world(vm);
    let effect = w.session.key(&doc, k);
    w.state_changed();
    keep_in_view(vm);
    let w = world(vm);
    match effect {
        Effect::None => (w.sink)(Output::Unused(k.clone())),
        Effect::Done | Effect::Reset(_) => {}
        Effect::Edited(n) => edited(vm, n, input_type(k), k.text.as_deref()),
        Effect::Chosen(n) => {
            let e = wrap(vm, n);
            let _ = hook(vm, "chosen", &[e]);
        }
        Effect::Focus(n) => move_focus(vm, n),
        Effect::Submit(n) => {
            let e = wrap(vm, n);
            if let Err(e) = hook(vm, "enter", &[e]) {
                report(vm, e);
            }
        }
    }
}

fn input_type(k: &Key) -> &'static str {
    match k.key.as_str() {
        "Backspace" => "deleteContentBackward",
        "Delete" => "deleteContentForward",
        "Enter" => "insertLineBreak",
        _ => "insertText",
    }
}

fn edited(vm: &mut Vm, n: NodeId, how: &str, data: Option<&str>) {
    let e = wrap(vm, n);
    let data = data.map_or(Value::Null, text_value);
    let _ = hook(vm, "edited", std::slice::from_ref(&e));
    let yes = Value::Bool(true);
    let init = [("bubbles", yes.clone()), ("composed", yes), ("data", data), ("inputType", text_value(how))];
    fire(vm, &e, "input", &init);
}

fn next_focusable(doc: &Document, from: Option<NodeId>, backwards: bool) -> Option<NodeId> {
    let index = |n: NodeId| doc.attr(n, "tabindex").and_then(|t| t.trim().parse::<i32>().ok()).unwrap_or(0);
    let mut all: Vec<NodeId> = doc
        .deep(Document::ROOT)
        .into_iter()
        .filter(|n| is_focusable(doc, *n) && index(*n) >= 0 && doc.tag(*n) != Some("dialog"))
        .collect();
    all.sort_by_key(|n| if index(*n) == 0 { i32::MAX } else { index(*n) });
    if all.is_empty() {
        return None;
    }
    let n = all.len();
    let at = from.and_then(|f| all.iter().position(|x| *x == f));
    all.get(match (at, backwards) {
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
        (None, false) => 0,
        (None, true) => n - 1,
    })
    .copied()
}
