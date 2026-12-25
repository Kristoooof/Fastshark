//! What the browser and the processes of the sites tell each other.
//!
//! A site process gets documents and input, and gives back pictures. Whatever
//! touches the outside world, it has to ask for (`Call`), and the browser
//! decides by what it knows itself, not by what the process claims.

use crate::wire;
use crate::wire::Blob;
use fastshark_engine::net::{Answered, CacheMode, Credentials, Manner, Post, Redirect, ReferrerPolicy};
use fastshark_engine::script::storage::{StoreAnswer, StoreCall};
use fastshark_engine::script::{DialogKind, MouseKind};
use fastshark_engine::session::{Key, Modifiers};
use fastshark_engine::text::Installed;
use fastshark_engine::{Navigation, Url, Viewport};
use std::sync::Arc;

/// From the browser to the process of a site.
#[derive(Debug)]
pub enum ToSite {
    Hello(Box<Hello>),
    /// Where to draw: two pictures of this size, in shared memory.
    Buffer {
        id: u32,
        width: u32,
        height: u32,
        handle: u64,
    },
    /// None of the tabs is visible any more.
    NoBuffer,
    /// Where to put sound: a ring in shared memory. No rate means no device.
    Sound {
        rate: u32,
        handle: u64,
    },
    Open(Box<Open>),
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
    /// Answered at once, unless the process is stuck.
    Ping,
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
    Hello(h), Buffer { id, width, height, handle }, NoBuffer, Sound { rate, handle }, Open(o), Cancel { tab }, Tab { tab, input },
    Close { tab }, Reply { id, answer }, Socket { id, event }, Report { id }, Ping, Crash, TryEscape { file, address, other },
});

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

/// What a script does with a WebSocket.
#[derive(Debug)]
pub enum SocketAction {
    Connect { url: Url, page: Url, protocols: Vec<String> },
    Text(String),
    Data(Blob),
    Close(Option<u16>, String),
    HangUp,
}
wire!(enum SocketAction { Connect { url, page, protocols }, Text(t), Data(d), Close(c, r), HangUp });

#[derive(Debug)]
pub enum SocketEvent {
    Open(String),
    Text(String),
    Data(Blob),
    Sent(u64),
    Closed { code: u16, reason: String, clean: bool },
}
wire!(enum SocketEvent { Open(p), Text(t), Data(d), Sent(n), Closed { code, reason, clean } });

#[derive(Debug)]
pub struct Hello {
    pub language: Option<String>,
    pub fonts: Vec<Installed>,
    /// Sends what scripts write to the console.
    pub console: bool,
    /// Pictures are decoded before the page is drawn, not after.
    pub patient: bool,
}
wire!(struct Hello { language, fonts, console, patient });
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
    pub viewport: Viewport,
    pub scale: f32,
    pub visible: bool,
    /// Where the user was when leaving the page earlier.
    pub scroll: f32,
    pub referrer: Option<Url>,
    pub history: usize,
    pub scripts: bool,
    /// What the user had done before the page was frozen.
    pub kept: Blob,
}

wire!(struct Open {
    tab, doc, url, posted, status, content_type, body, viewport, scale, visible, scroll, referrer, history, scripts,
    kept,
});

#[derive(Clone, Debug)]
pub enum TabInput {
    Viewport(Viewport, f32),
    Visible(bool),
    /// Position in CSS pixels.
    Mouse {
        kind: MouseKind,
        x: f32,
        y: f32,
        button: u8,
        modifiers: Modifiers,
    },
    /// Scrolls whatever is under the mouse.
    Wheel {
        x: f32,
        y: f32,
        dy: f32,
        modifiers: Modifiers,
    },
    /// The scroll bar was dragged.
    ScrollBy(f32),
    Key(Key),
    KeyUp(Key),
    Paste(String),
    Copy {
        cut: bool,
    },
    SelectAll,
    /// Another entry of the history that belongs to the same page.
    Went {
        url: Url,
        state: u64,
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
    FindStep(i32),
    /// Leaves the current match selected.
    FindEnd,
    /// Asks for the selected text, to search for it.
    Selected,
    /// To a dialog.
    Answer {
        id: u64,
        value: Option<String>,
    },
    /// The browser has taken over the last picture.
    Shown,
    /// The page has the whole screen now, or not.
    Fullscreen(bool),
    /// Asks for `TabEvent::Frozen`.
    Freeze,
}

wire!(enum TabInput {
    Viewport(v, s), Visible(v), Mouse { kind, x, y, button, modifiers }, Wheel { x, y, dy, modifiers }, ScrollBy(y),
    Key(k), KeyUp(k), Paste(s), Copy { cut }, SelectAll, Went { url, state, scroll }, HistoryLength(n),
    Stored { key, old, new, url }, Find(s), FindStep(s), FindEnd, Selected, Answer { id, value }, Shown, Fullscreen(on),
    Freeze,
});

/// From the process of a site to the browser.
#[derive(Debug)]
pub enum ToBrowser {
    /// A picture is ready in one half of the shared memory.
    Frame {
        tab: u64,
        doc: u64,
        buffer: u32,
        half: u8,
        /// The only place that differs from the picture before: left, top,
        /// right and bottom.
        changed: Option<((i32, i32), (i32, i32))>,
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
    /// The process chooses the number, which only means something to itself.
    Socket {
        id: u64,
        action: SocketAction,
    },
    Call {
        id: u64,
        call: Call,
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
    Pong,
    /// Something will be heard, or nothing any more.
    Sound(bool),
    /// Whether the system enforces the limits of the process.
    Confined(bool),
    /// What a test found out about the walls around the process.
    Escaped(Vec<String>),
}

wire!(enum ToBrowser {
    Frame { tab, doc, buffer, half, changed }, Look { tab, doc, look }, Event { tab, doc, event }, Call { id, call },
    Took { id, bytes }, Report { id, report }, Socket { id, action }, Pong, Sound(on), Confined(yes), Escaped(l),
});

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    Text,
}
wire!(
    enum Cursor {
        Arrow,
        Hand,
        Text,
    }
);

/// What the browser shows around the page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub title: String,
    /// Address of the link under the mouse.
    pub link: Option<String>,
    pub cursor: Cursor,
    pub scroll: f32,
    pub height: f32,
    /// Number of the current match and of all.
    pub found: (usize, usize),
}
wire!(struct Look { title, link, cursor, scroll, height, found });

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
    },
    Reload,
    Entry {
        url: Url,
        state: u64,
        replace: bool,
    },
    Go(i32),
    Copy(String),
    /// Text for the search bar.
    Selected(String),
    Message(String),
    Dialog {
        id: u64,
        kind: DialogKind,
        text: String,
        value: String,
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
    /// The page has finished loading.
    Loaded,
    /// It wants the whole screen, or gives it back.
    Fullscreen(bool),
    /// A film is playing.
    Awake(bool),
    Frozen(Frozen),
}

wire!(enum TabEvent {
    Opened { scripted }, Refresh(s, u), Navigate { url, post, replace, new_tab }, Reload,
    Entry { url, state, replace }, Go(n), Copy(s), Selected(s), Message(s), Dialog { id, kind, text, value },
    Log { level, text }, Stored { key, old, new }, Loaded, Fullscreen(on), Awake(on),
    Frozen(f),
});

/// Something only the browser can do. `page` is checked: it has to belong to
/// the site of the process.
#[derive(Debug)]
pub enum Call {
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
    Part { url, page, from, length },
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
    Names(n), Bytes(b), Number(n), Refused, Part { bytes, whole, total },
});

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
    /// How often something was there already, had the same content, or was new.
    pub shared: (u64, u64),
    pub new: u64,
    /// The operating system limits what the process may do.
    pub confined: bool,
}
wire!(struct Report {
    pages, documents, styles, layouts, images, fonts, bitmaps, shared, new, confined,
});

wire!(struct Viewport { width, height });
wire!(struct Modifiers { shift, ctrl, alt, meta });
wire!(struct Key { key, code, text, repeat, modifiers });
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
});
wire!(
    enum StoreAnswer {
        Text(t),
        Done(d),
        Keys(k),
    }
);

impl TabEvent {
    pub fn navigate(to: Navigation, replace: bool, new_tab: bool) -> TabEvent {
        TabEvent::Navigate { url: to.url, post: to.post.map(|p| Post::clone(&p)), replace, new_tab }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{In, Wire, read, write};

    fn samples() -> Vec<Vec<u8>> {
        let u = Url::parse("https://a.hu/x?y#z").expect("url");
        let all = [
            ToBrowser::Frame { tab: 1, doc: 2, buffer: 3, half: 1, changed: Some(((1, -2), (3, 4))) },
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
