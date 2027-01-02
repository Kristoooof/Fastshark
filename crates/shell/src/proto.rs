//! What the browser and the processes of the sites tell each other.
//!
//! A site process gets documents and input, and gives back pictures. Whatever
//! touches the outside world, it has to ask for (`Call`), and the browser
//! decides by what it knows itself, not by what the process claims.

use crate::film;
use crate::gpu;
use crate::wire;
use crate::wire::Blob;
use fastshark_engine::capture::{Ear, Eye, Listen, Note, Wanted as Devices};
use fastshark_engine::net::{Answered, CacheMode, Credentials, Manner, Post, Redirect, ReferrerPolicy};
use fastshark_engine::pads::Pad;
use fastshark_engine::passkey::{Known, New, Proof, Wish as KeyWish};
use fastshark_engine::script::frames::{Address, Around, Limits, Opener};
use fastshark_engine::script::storage::{StoreAnswer, StoreCall};
use fastshark_engine::script::{Clip, DialogKind, History, MouseKind, Past, Saved, Small};
use fastshark_engine::session::{Key, Modifiers};
use fastshark_engine::speech::{self, Say, Voice};
use fastshark_engine::text::Installed;
use fastshark_engine::transport::{Deed, News};
use fastshark_engine::{Navigation, Url, Viewport};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

/// From the browser to the process of a site.
#[derive(Debug)]
pub enum ToSite {
    /// From a microphone or a camera.
    Grab {
        id: u64,
        event: Held,
    },
    /// Something has come for a call.
    Way {
        id: u64,
        news: Path,
    },
    Gl {
        id: u64,
        event: gpu::Event,
    },
    Film {
        id: u64,
        event: film::Event,
    },
    Hello(Box<Hello>),
    /// Where to draw a page: two pictures of this size, in shared memory.
    Buffer {
        tab: u64,
        id: u32,
        width: u32,
        height: u32,
        handle: u64,
    },
    /// Nobody sees this page any more.
    NoBuffer {
        tab: u64,
    },
    /// Something was sent to a port that this process gave away.
    Port {
        port: u64,
        parcel: Mail,
    },
    /// Where to put sound: a ring in shared memory. No rate means no device.
    Sound {
        device: String,
        rate: u32,
        handle: u64,
    },
    /// What these tabs play is wanted as `Heard`, and nothing else.
    Listen(Vec<u64>),
    Open(Box<Open>),
    /// The beginning of a page that will come with `Open`, so that its files can
    /// be loaded already.
    Early {
        tab: u64,
        url: Url,
        content_type: String,
        start: Blob,
    },
    /// Forget a page that is still loading.
    Cancel {
        tab: u64,
    },
    Tab {
        tab: u64,
        input: TabInput,
    },
    Close {
        tab: u64,
    },
    /// News from what is read aloud.
    Speech {
        id: u64,
        event: speech::Event,
    },
    /// Something happened to a WebSocket of this process.
    Socket {
        id: u64,
        event: SocketEvent,
    },
    Reply {
        id: u64,
        answer: Answer,
    },
    Report {
        id: u64,
    },
    /// Wants a page from the service worker for its address.
    Serve {
        id: u64,
        url: Url,
    },
    /// Answered at once, unless the process is stuck.
    Ping,
    /// Scripts may see other cookies than before.
    Cookies,
    /// The user has cleared what pages had stored.
    Cleared,
    /// The window is on a screen of this size now, in CSS pixels.
    Screen(Option<(f32, f32)>),
    /// Whether the user likes dark pages.
    Dark(bool),
    /// All game controllers, for a site that has asked for them.
    Pads(Vec<Pad>),
    /// Only for tests: end at once, as if by a grave error.
    Crash,
    /// Only for tests: try what must not be possible.
    TryEscape {
        file: String,
        address: String,
        other: Url,
    },
}

wire!(enum ToSite {
    Grab { id, event },
    Way { id, news },
    Gl { id, event },
    Film { id, event },
    Hello(h), Buffer { tab, id, width, height, handle }, NoBuffer { tab }, Port { port, parcel }, Sound { device, rate, handle }, Listen(tabs), Open(o), Early { tab, url, content_type, start }, Cancel { tab }, Tab { tab, input },
    Close { tab }, Reply { id, answer }, Socket { id, event }, Speech { id, event }, Report { id }, Serve { id, url }, Ping, Cookies, Cleared, Screen(size), Dark(yes), Pads(all), Crash, TryEscape { file, address, other },
});

wire!(struct Pad { index, buttons, triggers, axes });

/// A message of a script, with the numbers of the ports that go along.
#[derive(Clone, Debug)]
pub struct Mail {
    pub bytes: Blob,
    pub ports: Vec<u64>,
}
wire!(struct Mail { bytes, ports });

/// See [`fastshark_engine::depot::FileCall`].
#[derive(Debug)]
pub enum FileJob {
    Names,
    Length(String),
    Read { name: String, from: u64, length: u64 },
    Append(String, Blob),
    Replace(String, Blob),
    Remove(String),
}
wire!(enum FileJob { Names, Length(n), Read { name, from, length }, Append(n, b), Replace(n, b), Remove(n) });

type SpeechAction = speech::Action;
type SpeechEvent = speech::Event;
wire!(struct Voice { name, language, is_default });
wire!(struct Say { id, text, voice, rate, pitch, volume });
wire!(
    enum SpeechAction {
        Voices,
        Say(s),
        Stop,
        Pause,
        Resume,
    }
);
wire!(
    enum SpeechEvent {
        Voices(l),
        Started(id),
        Word(id, at, n),
        Ended(id),
        Failed(id),
    }
);

#[derive(Debug)]
pub enum Hold {
    /// For the page with this address.
    Open(Url, Devices),
    /// `true`: no pictures any more, `false`: no sound.
    Stop(bool),
}
wire!(
    enum Hold {
        Open(u, w),
        Stop(p),
    }
);
wire!(struct Devices { sound, picture, place, key, paste, note, listen });
wire!(struct Listen { language, goes_on, guesses });
wire!(struct Note { ask, title, body, silent, stays, icon });
wire!(struct Known { id, ways });
wire!(struct New { site, user, name, shown, kinds, kept });
wire!(struct KeyWish { domain, challenge, patience, place, sure, known, new });
wire!(struct Proof { id, client, data, signature, user, ways, kept });
wire!(struct Eye { device, screen, width, height, rate });
wire!(struct Ear { device, no_echo, no_noise, even });

/// See [`fastshark_engine::capture::Event`]. Sound has 16 bits.
#[derive(Debug)]
pub enum Held {
    Allowed(Option<String>, Option<String>),
    Refused(u8),
    Sound(Blob),
    Picture(u32, u32, Blob),
    Ended(bool),
    Place(String),
    Key(Box<Proof>),
    Clip(Box<Clip>),
    /// The user has chosen a notification.
    Clicked,
    Words(Vec<(String, f32)>, bool),
    Voice(bool),
    Nothing,
}
wire!(
    enum Held {
        Allowed(s, p),
        Refused(w),
        Sound(b),
        Picture(w, h, b),
        Ended(p),
        Place(p),
        Key(p),
        Clip(c),
        Clicked,
        Words(l, last),
        Voice(on),
        Nothing,
    }
);

/// Something that can be opened: what kind, its number and its name.
#[derive(Debug)]
pub struct Named {
    pub kind: u8,
    pub id: String,
    pub name: String,
}
wire!(struct Named { kind, id, name });

impl Named {
    pub fn unknown(kind: u8) -> Named {
        Named { kind, id: String::new(), name: String::new() }
    }
}

/// See [`fastshark_engine::rtc::ways::Act`].
#[derive(Debug)]
pub enum Step {
    Open,
    Send(u8, SocketAddr, Blob),
    Find(String),
    Name(u8, String),
    Line(u8, SocketAddr, Option<String>),
}
wire!(
    enum Step {
        Open,
        Send(way, to, data),
        Find(n),
        Name(way, n),
        Line(way, to, n),
    }
);

/// See [`fastshark_engine::rtc::ways::News`].
#[derive(Debug)]
pub enum Path {
    Open(Vec<SocketAddr>),
    Came(u8, SocketAddr, Blob),
    Found(String, Vec<IpAddr>),
    Lost(u8),
}
wire!(
    enum Path {
        Open(l),
        Came(way, from, data),
        Found(n, l),
        Lost(way),
    }
);

/// What a script does with a WebSocket.
#[derive(Debug)]
pub enum SocketAction {
    /// With the certificates that the page knows, if it is a WebTransport.
    Connect {
        url: Url,
        page: Url,
        protocols: Vec<String>,
        way: Option<Vec<Blob>>,
    },
    Deed(Deed),
    Text(String),
    Data(Blob),
    Close(Option<u16>, String),
    HangUp,
}
wire!(enum SocketAction { Connect { url, page, protocols, way }, Deed(d), Text(t), Data(d), Close(c, r), HangUp });

#[derive(Debug)]
pub enum SocketEvent {
    Open(String),
    Text(String),
    Data(Blob),
    Sent(u64),
    Closed { code: u16, reason: String, clean: bool },
    News(News),
}
wire!(enum Deed {
    Open { stream, both, order }, Order(n, o), Write { stream, data, last }, Want(n), Reset(n, code), Stop(n, code), Packet(d),
    Export { number, label, context, length }, Close(code, reason),
});
wire!(enum News {
    Ready(most, protocol, said), Opened(n), Came(n, both), Wrote(n), Data { stream, data, last }, Reset(n, code),
    Stopped(n, code), Packet(d), Exported(n, d), Draining, Closed(code, reason),
});
wire!(enum SocketEvent { News(n), Open(p), Text(t), Data(d), Sent(n), Closed { code, reason, clean } });

#[derive(Debug)]
pub struct Hello {
    pub language: Option<String>,
    /// The name of the time zone, which a site may not be able to find out.
    pub zone: String,
    pub fonts: Vec<Installed>,
    /// Sends what scripts write to the console.
    pub console: bool,
    /// Pictures are decoded before the page is drawn, not after.
    pub patient: bool,
    pub screen: Option<(f32, f32)>,
    /// The graphics card may help with films.
    pub films: bool,
    /// Pages may draw with it.
    pub gl: bool,
    /// The user likes dark pages.
    pub dark: bool,
}
wire!(struct Hello { language, zone, fonts, console, patient, screen, films, gl, dark });
wire!(struct Installed { path, index, families, name, style, weight, stretch, monospaced });

/// A document for a tab.
#[derive(Clone, Debug)]
pub struct Open {
    pub tab: u64,
    pub doc: u64,
    /// With the fragment.
    pub url: Url,
    pub posted: bool,
    pub status: u16,
    pub content_type: String,
    pub body: Arc<Blob>,
    /// See `Response::rules`.
    pub rules: (String, String),
    pub viewport: Viewport,
    pub scale: f32,
    pub visible: bool,
    /// Where the user was when leaving the page earlier.
    pub scroll: f32,
    pub referrer: Option<Url>,
    pub history: History,
    pub scripts: bool,
    /// Somebody inspects it, for which it needs the thread of its scripts.
    pub tools: bool,
    /// What the user had done before the page was frozen.
    pub kept: Blob,
    /// Set for a page in a frame of another one.
    pub around: Option<Around>,
    /// Set if another page has opened this window.
    pub opener: Option<Opener>,
}

wire!(struct Open {
    tab, doc, url, posted, status, content_type, body, rules, viewport, scale, visible, scroll, referrer, history, scripts,
    tools, kept, around, opener,
});
wire!(struct Saved { key, id, data });
wire!(struct Past { url, saved, same });
wire!(struct History { length, past, at, kind, from, replaced });
wire!(struct Around { own, outer, name, alone });
wire!(struct Opener { window, url, name });

/// A frame that asks for a page.
#[derive(Debug)]
pub struct Wish {
    /// How the process calls the frame, and this load.
    pub number: u64,
    pub load: u64,
    pub url: Url,
    pub post: Option<Post>,
    pub text: Option<String>,
    pub name: String,
    pub limits: Limits,
    pub size: (f32, f32),
}
wire!(struct Wish { number, load, url, post, text, name, limits, size });
wire!(struct Limits { alone, no_scripts, no_top });

/// See [`fastshark_engine::script::frames::Answer`].
#[derive(Clone, Debug)]
pub enum Framed {
    Here { url: Url, posted: bool, status: u16, content_type: String, body: Arc<Blob>, rules: (String, String) },
    There(u64),
    Loaded,
    Failed,
}
wire!(enum Framed { Here { url, posted, status, content_type, body, rules }, There(id), Loaded, Failed });

/// The place of a frame in a picture, in pixels: left, top, right and bottom,
/// and the same for the part that can be seen. A frame may have several.
#[derive(Clone, Copy, Debug)]
pub struct Hole {
    pub frame: u64,
    /// See [`fastshark_engine::paint::Place::below`].
    pub below: Option<u32>,
    pub area: ((i32, i32), (i32, i32)),
    pub clip: ((i32, i32), (i32, i32)),
}
wire!(struct Hole { frame, below, area, clip });

#[derive(Clone, Debug)]
pub enum TabInput {
    Viewport(Viewport, f32),
    Visible(bool),
    /// See [`fastshark_engine::script::Input::Focused`].
    Focused(bool, bool, bool),
    /// Position in CSS pixels.
    Mouse {
        /// Tells it apart, for `TabEvent::Pass`.
        n: u64,
        kind: MouseKind,
        x: f32,
        y: f32,
        button: u8,
        modifiers: Modifiers,
    },
    /// Scrolls whatever is under the mouse.
    Wheel {
        n: u64,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        /// Whether it takes a moment. A finger on a pad moves the page itself.
        smooth: bool,
        modifiers: Modifiers,
    },
    /// The scroll bar was dragged, or a frame is at its end and leaves the
    /// wheel to the page around, which takes a moment.
    ScrollBy(f32, bool),
    Key(Key),
    KeyUp(Key),
    Paste(Clip),
    Copy {
        cut: bool,
    },
    SelectAll,
    /// Another entry of the history that belongs to the same page.
    Went {
        url: Url,
        key: String,
        scroll: Option<f32>,
    },
    HistoryLength(usize),
    Stored {
        key: Option<String>,
        old: Option<String>,
        new: Option<String>,
        url: String,
    },
    /// A new text to search for.
    Find(String),
    /// Which of the matches is the current one. The others only look like it.
    FindAt(Option<usize>),
    /// See [`fastshark_engine::script::Input::Tools`].
    Tools(String),
    /// See [`fastshark_engine::script::Input::ToFrame`].
    ToFrame(u64),
    /// Leaves the current match selected.
    FindEnd,
    /// Asks for the selected text, to search for it.
    Selected,
    /// To a dialog.
    Answer {
        id: u64,
        value: Option<String>,
    },
    /// The files that `TabEvent::Choose` was about; none if the user did not
    /// want to.
    Chosen(Vec<Given>),
    /// The user has let go of files here, in CSS pixels.
    Dropped(f32, f32, Vec<Given>),
    /// The browser has taken over the last picture.
    Shown,
    /// The page has the whole screen now, or not.
    Small(Small),
    Fullscreen(bool),
    /// Asks for `TabEvent::Frozen`.
    Freeze,
    /// About the page for a frame: its number, that of the load, and the news.
    Framed(u64, u64, Framed),
    /// A message for a window: the number of its frame or 0, who sent it, and
    /// the origin of that.
    Posted {
        to: u64,
        from: Address,
        origin: String,
        mail: Mail,
    },
    /// See [`fastshark_engine::script::Input::Window`].
    Window(u64, bool, Option<String>),
    /// The page in the frame with this number has the whole screen, or not.
    FrameFull(u64, bool),
    /// The page in the frame with this number is transparent, or not.
    FrameClear(u64, bool),
}

wire!(
    enum Small {
        Start,
        Size(w, h),
        Toggle,
        Closed(pause),
    }
);
wire!(enum TabInput {
    Viewport(v, s), Visible(v), Focused(h, o, a), Mouse { n, kind, x, y, button, modifiers }, Wheel { n, x, y, dx, dy, smooth, modifiers }, ScrollBy(y, s),
    Key(k), KeyUp(k), Paste(s), Copy { cut }, SelectAll, Went { url, key, scroll }, HistoryLength(n),
    Stored { key, old, new, url }, Find(s), FindAt(i), ToFrame(n), FindEnd, Selected, Answer { id, value }, Chosen(f), Dropped(x, y, f), Shown, Small(s), Fullscreen(on),
    Freeze, Framed(n, l, a), Posted { to, from, origin, mail }, Window(id, gone, url), FrameFull(n, on), FrameClear(n, on), Tools(t),
});

/// What the user clicked on with the right button.
#[derive(Clone, Debug, Default)]
pub struct Under {
    pub link: Option<Url>,
    pub image: Option<Url>,
    pub editable: bool,
    /// Something is selected that can be copied.
    pub selected: bool,
    /// The page shows a film.
    pub film: bool,
}
wire!(struct Under { link, image, editable, selected, film });

/// A file that the user gives to a page.
#[derive(Clone, Debug)]
pub struct Given {
    pub name: String,
    pub kind: String,
    pub modified: u64,
    pub bytes: Blob,
}
wire!(struct Given { name, kind, modified, bytes });

/// An area by its upper left and lower right corner.
pub type Corners = ((i32, i32), (i32, i32));

/// From the process of a site to the browser.
#[derive(Debug)]
pub enum ToBrowser {
    /// A page wants to hear or see the user. Without an action it does not
    /// any more.
    Grab {
        id: u64,
        action: Option<Hold>,
    },
    /// A page talks to another browser. Without an action it is over.
    Way {
        id: u64,
        action: Option<Step>,
    },
    /// A page draws with the graphics card. Without an action it is over.
    Gl {
        id: u64,
        action: Option<gpu::Action>,
    },
    /// It wants to know about game controllers.
    Pads,
    Rumble {
        pad: u8,
        time: u32,
        strong: f32,
        weak: f32,
    },
    /// A film that the graphics card may help with. Without an action it is
    /// over.
    Film {
        id: u64,
        action: Option<film::Action>,
    },
    /// A picture is ready in one half of the shared memory.
    Frame {
        tab: u64,
        doc: u64,
        buffer: u32,
        half: u8,
        /// The only places that differ from the picture before: left, top,
        /// right and bottom.
        changed: Option<Vec<Corners>>,
        /// Frames whose pictures other processes make. There, the upper eight
        /// bits of a pixel say how much of it lies above of the frame.
        holes: Vec<Hole>,
        /// The page has no background of its own.
        clear: bool,
    },
    Look {
        tab: u64,
        doc: u64,
        look: Look,
    },
    Event {
        tab: u64,
        doc: u64,
        event: TabEvent,
    },
    /// Something for a port that another process has.
    Port {
        port: u64,
        parcel: Mail,
    },
    /// The process chooses the number, which only means something to itself.
    Socket {
        id: u64,
        action: SocketAction,
    },
    Call {
        id: u64,
        call: Call,
    },
    /// Reads something aloud. Without an action nobody wants that any more.
    Speech {
        id: u64,
        action: Option<speech::Action>,
    },
    /// The process has taken so many bytes of an answer to `Call::Fetch`, or
    /// wants no more of it.
    Took {
        id: u64,
        bytes: Option<u64>,
    },
    Report {
        id: u64,
        report: Report,
    },
    /// The answer to `Serve`. Without a page the network has to do.
    Served {
        id: u64,
        page: Option<Served>,
    },
    Pong,
    /// Something will be heard, or nothing any more. The usual loudspeaker has
    /// no name.
    Sound {
        device: String,
        on: bool,
    },
    /// What a tab plays that others may hear: 48000 frames per second of 16 bits.
    Heard {
        tab: u64,
        /// One for each loudspeaker.
        part: u32,
        sound: Blob,
    },
    /// Whether the system enforces the limits of the process.
    Confined(bool),
    /// What a test found out about the walls around the process.
    Escaped(Vec<String>),
    /// Something in here is broken: what, and where in the program.
    Broken(String),
    /// Only from the browser to itself: a tab of this site has to be seen, or a
    /// tab with this address if `true`.
    Seek(Url, bool),
}

wire!(enum ToBrowser {
    Grab { id, action },
    Way { id, action },
    Gl { id, action },
    Film { id, action },
    Frame { tab, doc, buffer, half, changed, holes, clear }, Port { port, parcel }, Look { tab, doc, look }, Event { tab, doc, event }, Call { id, call },
    Took { id, bytes }, Report { id, report }, Served { id, page }, Socket { id, action }, Speech { id, action }, Pong, Pads, Rumble { pad, time, strong, weak }, Sound { device, on }, Heard { tab, part, sound }, Confined(yes), Escaped(l), Broken(why), Seek(url, exact),
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    None,
    Hand,
    Text,
    VerticalText,
    ContextMenu,
    Help,
    Progress,
    Wait,
    Cell,
    Crosshair,
    Alias,
    Copy,
    Move,
    NoDrop,
    NotAllowed,
    Grab,
    Grabbing,
    AllScroll,
    ColResize,
    RowResize,
    NResize,
    EResize,
    SResize,
    WResize,
    NeResize,
    NwResize,
    SeResize,
    SwResize,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ZoomIn,
    ZoomOut,
}
wire!(
    enum Cursor {
        Arrow,
        None,
        Hand,
        Text,
        VerticalText,
        ContextMenu,
        Help,
        Progress,
        Wait,
        Cell,
        Crosshair,
        Alias,
        Copy,
        Move,
        NoDrop,
        NotAllowed,
        Grab,
        Grabbing,
        AllScroll,
        ColResize,
        RowResize,
        NResize,
        EResize,
        SResize,
        WResize,
        NeResize,
        NwResize,
        SeResize,
        SwResize,
        EwResize,
        NsResize,
        NeswResize,
        NwseResize,
        ZoomIn,
        ZoomOut,
    }
);

impl Cursor {
    /// As CSS calls it. `None` if the browser has to decide.
    pub fn of(name: &str) -> Option<Cursor> {
        Some(match name {
            "default" => Cursor::Arrow,
            "none" => Cursor::None,
            "pointer" => Cursor::Hand,
            "text" => Cursor::Text,
            "vertical-text" => Cursor::VerticalText,
            "context-menu" => Cursor::ContextMenu,
            "help" => Cursor::Help,
            "progress" => Cursor::Progress,
            "wait" => Cursor::Wait,
            "cell" => Cursor::Cell,
            "crosshair" => Cursor::Crosshair,
            "alias" => Cursor::Alias,
            "copy" => Cursor::Copy,
            "move" => Cursor::Move,
            "no-drop" => Cursor::NoDrop,
            "not-allowed" => Cursor::NotAllowed,
            "grab" => Cursor::Grab,
            "grabbing" => Cursor::Grabbing,
            "all-scroll" => Cursor::AllScroll,
            "col-resize" => Cursor::ColResize,
            "row-resize" => Cursor::RowResize,
            "n-resize" => Cursor::NResize,
            "e-resize" => Cursor::EResize,
            "s-resize" => Cursor::SResize,
            "w-resize" => Cursor::WResize,
            "ne-resize" => Cursor::NeResize,
            "nw-resize" => Cursor::NwResize,
            "se-resize" => Cursor::SeResize,
            "sw-resize" => Cursor::SwResize,
            "ew-resize" => Cursor::EwResize,
            "ns-resize" => Cursor::NsResize,
            "nesw-resize" => Cursor::NeswResize,
            "nwse-resize" => Cursor::NwseResize,
            "zoom-in" => Cursor::ZoomIn,
            "zoom-out" => Cursor::ZoomOut,
            _ => return None,
        })
    }
}

/// What the browser shows around the page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub title: String,
    /// Address of the link under the mouse.
    pub link: Option<String>,
    pub cursor: Cursor,
    pub scroll: f32,
    pub height: f32,
    /// How far it has moved sideways, and how far it can.
    pub across: (f32, f32),
    /// Number of the current match, or [`NOT_HERE`], and of all.
    pub found: (usize, usize),
}
/// None of the matches is the current one.
pub const NOT_HERE: usize = usize::MAX;

wire!(struct Look { title, link, cursor, scroll, height, across, found });

/// What is left of a page that is frozen.
#[derive(Debug)]
pub struct Frozen {
    pub width: u32,
    pub height: u32,
    /// `0xRRGGBB`, four bytes each.
    pub pixels: Blob,
    /// Where its film is, in seconds.
    pub film: f32,
    /// What the user did. Only the page itself can read it.
    pub done: Blob,
}
wire!(struct Frozen { width, height, pixels, film, done });

#[derive(Debug)]
pub enum TabEvent {
    /// The document took the place of the one before.
    Opened {
        scripted: bool,
    },
    /// `<meta http-equiv=refresh>`: seconds and address.
    Refresh(f32, Url),
    Navigate {
        url: Url,
        post: Option<Post>,
        replace: bool,
        new_tab: bool,
        /// See `Navigation::saved`.
        saved: Vec<u8>,
    },
    Reload,
    Entry {
        url: Url,
        state: u64,
        replace: bool,
        saved: Saved,
    },
    /// See [`fastshark_engine::script::Output::Saved`].
    Saved(Saved),
    Go(i32),
    Copy(Clip),
    /// The page has not used the key with this number.
    Unused(u32),
    /// Text for the search bar.
    Selected(String),
    Message(String),
    Dialog {
        id: u64,
        kind: DialogKind,
        text: String,
        value: String,
    },
    /// The right button was used, and the page has nothing of its own for that.
    Menu(Under),
    /// It would like to have files.
    Choose {
        accept: String,
        many: bool,
    },
    Log {
        level: String,
        text: String,
    },
    Stored {
        key: Option<String>,
        old: Option<String>,
        new: Option<String>,
    },
    /// To the other end of the inspector.
    Tools(String),
    /// The page has finished loading.
    Loaded,
    /// It wants the whole screen, or gives it back.
    /// A film wants a small window of its own, with its size, or none does.
    Small(Option<(u32, u32)>),
    SmallPaused(bool),
    Fullscreen(bool),
    /// A film is playing.
    Awake(bool),
    Frozen(Frozen),
    /// A frame needs a page.
    Frame(Wish),
    /// The frame with this number has this size now.
    FrameSize(u64, f32, f32),
    FrameGone(u64),
    /// A message for a window elsewhere; `from` is a frame of this page or 0.
    Post {
        to: Address,
        from: u64,
        mail: Mail,
        origin: String,
    },
    /// Another page for a window elsewhere.
    Lead(u64, Url, Option<Post>),
    /// See [`fastshark_engine::script::Output::Popup`].
    Popup {
        number: u64,
        from: u64,
        to: Option<Url>,
        name: String,
    },
    /// Close a window, or 0 for its own, or bring one to the front.
    Shut(u64),
    Front(u64),
    /// What the mouse did (its number) concerns this frame.
    Pass(u64, u64),
    /// The mouse has left this frame.
    Left(u64),
    /// The user has clicked on this page itself, which did not have the
    /// keyboard.
    Mine,
    /// The page did not need the wheel; the one around it may.
    Unscrolled(f32),
    /// What is to be read aloud to those who do not see the page, and whether
    /// it is urgent.
    Announce(String, bool),
}

impl TabEvent {
    /// Whether `Frames` looks after it.
    pub fn is_about_frames(&self) -> bool {
        use TabEvent::*;
        matches!(
            self,
            Frame(_)
                | FrameSize(..)
                | FrameGone(_)
                | Post { .. }
                | Lead(..)
                | Pass(..)
                | Left(_)
                | Mine
                | Unscrolled(_)
                | Popup { .. }
                | Shut(_)
                | Front(_)
        )
    }
}

impl ToBrowser {
    /// Whether it comes from a page in a frame.
    pub fn is_of_frame(&self) -> bool {
        match self {
            ToBrowser::Frame { tab, .. } | ToBrowser::Look { tab, .. } | ToBrowser::Event { tab, .. } => {
                *tab >= crate::frames::FIRST
            }
            ToBrowser::Port { .. } => true,
            _ => false,
        }
    }
}

wire!(enum TabEvent {
    Opened { scripted }, Refresh(s, u), Navigate { url, post, replace, new_tab, saved }, Reload,
    Entry { url, state, replace, saved }, Saved(s), Go(n), Copy(s), Unused(n), Selected(s), Message(s), Dialog { id, kind, text, value }, Choose { accept, many }, Menu(u),
    Log { level, text }, Stored { key, old, new }, Loaded, Small(s), SmallPaused(on), Fullscreen(on), Awake(on),
    Frozen(f), Frame(w), FrameSize(n, w, h), FrameGone(n), Post { to, from, mail, origin }, Lead(n, u, p), Pass(n, f), Left(f), Mine,
    Popup { number, from, to, name }, Shut(n), Front(n),
    Unscrolled(d), Tools(t), Announce(t, on),
});

/// Something only the browser can do. `page` is checked: it has to belong to
/// the site of the process.
#[derive(Debug)]
pub enum Call {
    /// The microphones and cameras of the computer.
    Devices {
        page: Url,
    },
    /// Whether the computer can keep passkeys.
    Keeps {
        page: Url,
    },
    /// Opens a tab, right after a notification of this page was chosen.
    Visit {
        page: Url,
        to: Url,
    },
    /// Pictures, styles, fonts and scripts.
    Get {
        url: Url,
        kind: Kind,
        page: Url,
        reload: bool,
    },
    Fetch {
        url: Url,
        method: String,
        headers: Vec<(String, String)>,
        body: Option<Blob>,
        credentials: Credentials,
        cors: bool,
        page: Url,
        manner: Manner,
    },
    Cookies {
        page: Url,
    },
    SetCookie {
        page: Url,
        text: String,
    },
    /// Some bytes of a film.
    Part {
        url: Url,
        page: Url,
        from: u64,
        length: u64,
    },
    /// Files of the databases of an origin.
    File {
        origin: String,
        job: FileJob,
    },
    /// `tab` for `sessionStorage`.
    Store {
        tab: Option<u64>,
        call: StoreCall,
    },
}

wire!(enum Call {
    Get { url, kind, page, reload }, Fetch { url, method, headers, body, credentials, cors, page, manner },
    Cookies { page }, SetCookie { page, text }, Store { tab, call }, File { origin, job },
    Part { url, page, from, length }, Devices { page }, Keeps { page }, Visit { page, to },
});

/// The kinds a page may ask for; documents are up to the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Style,
    Image,
    Font,
    Script,
}
wire!(
    enum Kind {
        Style,
        Image,
        Font,
        Script,
    }
);

#[derive(Debug)]
pub enum Answer {
    Devices(Vec<Named>),
    Got {
        url: Url,
        status: u16,
        content_type: String,
        body: Blob,
        fresh_for: std::time::Duration,
    },
    /// What a `Fetch` gets first. Then come parts of the body and an end.
    Head {
        url: Url,
        redirected: bool,
        status: u16,
        status_text: String,
        headers: Vec<(String, String)>,
        kind: Answered,
    },
    Data(Blob),
    End,
    Failed(String),
    Text(String),
    Part {
        bytes: Blob,
        whole: bool,
        total: Option<u64>,
    },
    Names(Vec<String>),
    Bytes(Blob),
    Number(u64),
    Stored(StoreAnswer),
    Refused,
}

wire!(enum Answer {
    Got { url, status, content_type, body, fresh_for },
    Head { url, redirected, status, status_text, headers, kind }, Data(b), End, Failed(s), Text(s), Stored(a),
    Names(n), Bytes(b), Number(n), Refused, Part { bytes, whole, total }, Devices(l),
});

/// A document that a service worker has made.
#[derive(Debug)]
pub struct Served {
    pub url: Url,
    pub status: u16,
    pub content_type: String,
    pub body: Blob,
    pub rules: (String, String),
}
wire!(struct Served { url, status, content_type, body, rules });

/// Memory of one process, in bytes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub pages: usize,
    pub documents: usize,
    pub styles: usize,
    pub layouts: usize,
    pub images: usize,
    pub fonts: usize,
    pub bitmaps: usize,
    /// Of scripts: objects, buffers, long texts, garbage, code and source.
    pub scripts: Vec<usize>,
    /// What is loaded of films.
    pub films: usize,
    /// How often something was there already, had the same content, or was new.
    pub shared: (u64, u64),
    pub new: u64,
    /// The operating system limits what the process may do.
    pub confined: bool,
}
wire!(struct Report {
    pages, documents, styles, layouts, images, fonts, bitmaps, scripts, films, shared, new, confined,
});

wire!(struct Viewport { width, height });
wire!(struct Modifiers { shift, ctrl, alt, meta });
wire!(struct Key { key, code, text, repeat, modifiers, ask });
impl crate::wire::Wire for Clip {
    fn put(&self, o: &mut Vec<u8>) {
        self.text.put(o);
        self.html.put(o);
        self.picture.as_ref().map(|p| (p.0, p.1.len())).put(o);
        o.extend(self.picture.iter().flat_map(|p| &p.1));
    }
    fn take(i: &mut crate::wire::In) -> Option<Self> {
        let (text, html) = (crate::wire::Wire::take(i)?, crate::wire::Wire::take(i)?);
        let picture = match <Option<((u32, u32), usize)> as crate::wire::Wire>::take(i)? {
            Some((size, n)) => Some((size, i.bytes(n)?.to_vec())),
            None => None,
        };
        Some(Clip { text, html, picture })
    }
}
wire!(struct Post { content_type, body });
wire!(
    enum MouseKind {
        Move,
        Leave,
        Down,
        Up,
        Wheel(x, y),
    }
);
wire!(
    enum DialogKind {
        Alert,
        Confirm,
        Prompt,
    }
);
wire!(struct Manner { redirect, cache, policy, referrer, no_referrer, asks });
wire!(
    enum CacheMode {
        Default,
        NoStore,
        Reload,
        NoCache,
        ForceCache,
        OnlyIfCached,
    }
);
wire!(
    enum ReferrerPolicy {
        NoReferrer,
        NoReferrerWhenDowngrade,
        SameOrigin,
        Origin,
        StrictOrigin,
        OriginWhenCrossOrigin,
        StrictOriginWhenCrossOrigin,
        UnsafeUrl,
    }
);
wire!(
    enum Answered {
        Basic,
        Cors,
        Opaque,
        Redirect,
    }
);
wire!(
    enum Redirect {
        Follow,
        Error,
        Manual,
    }
);
wire!(
    enum Credentials {
        Omit,
        SameOrigin,
        Include,
    }
);
wire!(enum StoreCall {
    Get { origin, key }, Set { origin, key, value }, Remove { origin, key }, Clear { origin }, Keys { origin },
    All { origin },
});
wire!(
    enum StoreAnswer {
        Text(t),
        Done(d),
        Keys(k),
        All(a),
    }
);

impl TabEvent {
    pub fn navigate(to: Navigation, replace: bool, new_tab: bool) -> TabEvent {
        let post = to.post.map(|p| Post::clone(&p));
        TabEvent::Navigate { url: to.url, post, replace, new_tab, saved: to.saved }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{In, Wire, read, write};

    fn samples() -> Vec<Vec<u8>> {
        let u = Url::parse("https://a.hu/x?y#z").expect("url");
        let all = [
            ToBrowser::Frame {
                tab: 1,
                doc: 2,
                buffer: 3,
                half: 1,
                changed: Some(vec![((1, -2), (3, 4))]),
                holes: vec![Hole { frame: 7, below: Some(1), area: ((0, 0), (5, 6)), clip: ((1, 1), (2, 2)) }],
                clear: true,
            },
            ToBrowser::Port { port: 4, parcel: Mail { bytes: Blob(vec![1]), ports: vec![2, 3] } },
            ToBrowser::Event {
                tab: 1,
                doc: 2,
                event: TabEvent::Frame(Wish {
                    number: 1,
                    load: 2,
                    url: u.clone(),
                    post: None,
                    text: Some("<p>".into()),
                    name: "n".into(),
                    limits: Limits { alone: true, ..Default::default() },
                    size: (300.0, 150.0),
                }),
            },
            ToBrowser::Event {
                tab: 1,
                doc: 2,
                event: TabEvent::Post {
                    to: (1, 2),
                    from: 3,
                    mail: Mail { bytes: Blob(vec![9]), ports: vec![] },
                    origin: "*".into(),
                },
            },
            ToBrowser::Look {
                tab: 1, doc: 2, look: Look { title: "Cím".into(), found: (1, 2), ..Default::default() }
            },
            ToBrowser::Event { tab: 1, doc: 2, event: TabEvent::Refresh(1.5, u.clone()) },
            ToBrowser::Event {
                tab: 1,
                doc: 2,
                event: TabEvent::Dialog { id: 1, kind: DialogKind::Prompt, text: "a".into(), value: String::new() },
            },
            ToBrowser::Event {
                tab: 1,
                doc: 2,
                event: TabEvent::Frozen(Frozen {
                    width: 1,
                    height: 1,
                    pixels: Blob(vec![1, 2, 3, 0]),
                    film: 1.5,
                    done: Blob(vec![1]),
                }),
            },
            ToBrowser::Event { tab: 1, doc: 2, event: TabEvent::Choose { accept: ".a".into(), many: true } },
            ToBrowser::Call { id: 9, call: Call::Cookies { page: u.clone() } },
            ToBrowser::Call {
                id: 9,
                call: Call::Fetch {
                    url: u.clone(),
                    method: "POST".into(),
                    headers: vec![("a".into(), "b".into())],
                    body: Some(Blob(vec![1, 2, 3])),
                    credentials: Credentials::Include,
                    manner: Manner { redirect: Redirect::Manual, referrer: Some(u.clone()), ..Default::default() },
                    cors: true,
                    page: u,
                },
            },
            ToBrowser::Report { id: 3, report: Report { shared: (4, 5), ..Default::default() } },
        ];
        all.iter()
            .map(|m| {
                let mut o = Vec::new();
                write(&mut o, m).expect("written");
                let again: ToBrowser = read(&mut &o[..]).expect("read");
                assert_eq!(format!("{m:?}"), format!("{again:?}"));
                o
            })
            .collect()
    }

    #[test]
    fn there_and_back() {
        samples();
    }

    /// A process under the control of a page can send anything.
    #[test]
    fn nonsense() {
        let mut seed = 5u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n.max(1)
        };
        let samples = samples();
        for _ in 0..200_000 {
            let mut b = samples[random(samples.len())].clone();
            for _ in 0..=random(3) {
                let at = random(b.len());
                match random(3) {
                    0 => b[at] = random(256) as u8,
                    1 => b.truncate(at.max(1)),
                    _ => b[at] = 0xFF,
                }
            }
            let _ = read::<ToBrowser>(&mut &b[..]);
            let _ = ToBrowser::take(&mut In(&b));
        }
    }
}
