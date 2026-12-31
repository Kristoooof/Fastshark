//! One browser tab: its history, and which process shows the page.

use crate::freeze::{self, Kept};
use crate::proto::{Look, TabInput, ToSite};
use crate::sites::Site;
use crate::wire::Blob;
use fastshark_engine::capture::{Kind, Wanted, Why};
use fastshark_engine::script::{DialogKind, History, Past, Saved};
use fastshark_engine::session::TextField;
use fastshark_engine::{Navigation, Url};
use std::sync::Arc;
use std::time::Instant;

/// A document as the server sent it.
#[derive(Clone)]
pub struct Arrived {
    pub url: Url,
    pub posted: bool,
    pub status: u16,
    pub content_type: String,
    pub body: Arc<Blob>,
    /// See `Response::rules`.
    pub rules: (String, String),
    /// See `Response::apart`.
    pub apart: bool,
}

pub struct Entry {
    pub to: Navigation,
    pub scroll: f32,
    /// The answer to a form is kept, because asking for it again would send
    /// the form again.
    pub answer: Option<Arrived>,
    /// Number of the load that brought the page. Entries of the same page
    /// differ in their fragment, or in what a script put there.
    pub document: u64,
    /// Number of the state that a script saved with the entry.
    pub state: u64,
    /// What a script keeps here.
    pub saved: Saved,
}

/// What scripts may keep in one entry, and in all of a tab.
const MAX_SAVED: usize = 4 << 20;
const MAX_ALL_SAVED: usize = 32 << 20;

/// A name that nothing else has.
fn new_name() -> String {
    let mut b = [0u8; 16];
    if !fastshark_engine::random(&mut b) {
        b[..8].copy_from_slice(&fastshark_engine::script::worker::next_id().to_be_bytes());
    }
    (b[6], b[8]) = (b[6] & 0x0F | 0x40, b[8] & 0x3F | 0x80);
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

/// What a page says about an entry; names of another form are replaced.
fn checked(s: Saved) -> Saved {
    let name = |n: String| {
        let is_good = n.len() == 36 && n.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit());
        if is_good { n } else { new_name() }
    };
    let data = if s.data.len() > MAX_SAVED { Vec::new() } else { s.data };
    Saved { key: name(s.key), id: name(s.id), data }
}

/// Which process wants something, the number it has there, for whom, and what.
pub struct Asked {
    pub site: Arc<Site>,
    pub id: u64,
    pub origin: String,
    pub wish: Wanted,
    /// Windows that may be shown instead of the whole screen, after that one.
    pub choices: (Vec<String>, usize),
    pub windows: Vec<String>,
}

/// What the user allows with that. For the screen it is a question each time.
pub fn kinds(w: &Wanted) -> Vec<Kind> {
    let is_screen = w.picture.as_ref().is_some_and(|p| p.screen);
    let all = [
        (w.sound.is_some() && !is_screen || w.listen.is_some(), Kind::Microphone),
        (w.picture.is_some() && !is_screen, Kind::Camera),
        (w.place.is_some(), Kind::Place),
        (w.paste, Kind::Clipboard),
        (w.note.is_some(), Kind::Notes),
    ];
    all.into_iter().filter(|a| a.0).map(|a| a.1).collect()
}

/// In the list of windows a tab has its number behind this.
pub const TAB: &str = "tab:";

impl Asked {
    /// The tab that the user has chosen instead of the screen.
    pub fn tab(&self) -> Option<u64> {
        self.windows.get(self.choices.1.checked_sub(1)?)?.strip_prefix(TAB)?.parse().ok()
    }

    /// The user has said yes.
    pub fn allow(&mut self) {
        for kind in kinds(&self.wish) {
            self.site.allow(&self.origin, kind);
        }
        let mut wish = self.wish.clone();
        if let Some(p) = wish.picture.as_mut().filter(|p| p.screen) {
            // Only the user says which one.
            let i = self.choices.1.checked_sub(1);
            p.device = i.and_then(|i| self.windows.get(i)).cloned().unwrap_or_default();
        }
        self.site.grab(std::mem::take(&mut self.id), wish);
    }
}

impl Drop for Asked {
    /// Without an answer it is a no.
    fn drop(&mut self) {
        if self.id != 0 {
            self.site.refuse(self.id, Why::Denied);
        }
    }
}

/// A question of the page, waiting for the user.
pub struct Dialog {
    pub id: u64,
    pub kind: DialogKind,
    pub text: String,
    pub field: TextField,
    /// A server asks for a name and this password.
    pub login: Option<(Url, TextField)>,
    /// A page wants to hear or see the user.
    pub grab: Option<Asked>,
    /// The frame that asks, its document, and where that is from.
    pub frame: Option<(u64, u64, String)>,
}

impl Dialog {
    pub fn focus_password(&mut self, on: bool) {
        if let Some((_, password)) = &mut self.login {
            (self.field.focused, password.focused) = (!on, on);
        }
    }

    /// The field that is written into.
    pub fn focused(&mut self) -> &mut TextField {
        match &mut self.login {
            Some((_, password)) if password.focused => password,
            _ => &mut self.field,
        }
    }
}

impl Entry {
    fn new(mut to: Navigation) -> Entry {
        let data = std::mem::take(&mut to.saved);
        let saved = checked(Saved { data, ..Saved::default() });
        Entry { to, scroll: 0.0, answer: None, document: 0, state: 0, saved }
    }
}

pub struct Tab {
    pub id: u64,
    pub history: Vec<Entry>,
    pub position: usize,
    /// How the current entry was reached, see [`History::kind`], and the key of
    /// the one before.
    pub came: (u8, String),
    /// What the current entry has replaced.
    pub replaced: Option<(Url, Saved)>,
    /// The process with the page that is shown.
    pub site: Option<Arc<Site>>,
    /// The process that is making the next page, with what it got.
    pub opening: Option<(Arc<Site>, Arrived)>,
    /// The process ended, and the page with it.
    pub crashed: bool,
    /// Why, for the page that says so.
    pub why: String,
    /// A film plays here.
    pub awake: bool,
    /// Title, scroll position and so on, as the page says.
    pub look: Look,
    /// The page has scripts.
    pub scripted: bool,
    /// We have written it ourselves, for example because the server cannot be
    /// reached.
    pub written: bool,
    /// Number of the load that brought the page.
    pub document: u64,
    /// The scripts have finished loading the page.
    pub complete: bool,
    pub dialog: Option<Dialog>,
    /// The user did something here; the page may do more right after that.
    pub touched: Option<Instant>,
    /// Number of the load in progress; answers to older ones are ignored.
    pub loading: Option<u64>,
    /// The page asked to go somewhere by itself.
    pub refresh: Option<(Instant, Url)>,
    /// What is left of the page while the tab is frozen.
    pub frozen: Option<Kept>,
    /// When the tab may be frozen; the one that is shown never is.
    pub rest_at: Option<Instant>,
    /// How often it went somewhere by itself, and since when.
    wandered: (Instant, u32),
}

impl Tab {
    pub fn new(id: u64) -> Tab {
        Tab {
            id,
            history: Vec::new(),
            position: 0,
            came: Default::default(),
            replaced: None,
            site: None,
            opening: None,
            crashed: false,
            why: String::new(),
            awake: false,
            look: Look::default(),
            scripted: false,
            written: false,
            document: 0,
            complete: true,
            dialog: None,
            touched: None,
            loading: None,
            refresh: None,
            frozen: None,
            rest_at: None,
            wandered: (Instant::now(), 0),
        }
    }

    /// Whether nothing stands in the way of freezing it.
    pub fn may_rest(&self) -> bool {
        let busy = self.crashed || self.loading.is_some() || self.dialog.is_some() || self.document == 0;
        self.rest_at.is_some() && self.site.is_some() && !busy
    }

    /// Gives the page up. `film`: where its film is, in seconds.
    pub fn freeze(&mut self, kept: Kept, film: f32) {
        let e = &mut self.history[self.position];
        e.scroll = self.look.scroll;
        if e.answer.is_none()
            && let Some(url) = freeze::address(&e.to.url, film)
        {
            e.to.url = url;
        }
        if let Some(s) = self.site.take() {
            s.send(ToSite::Close { tab: self.id });
        }
        (self.look.height, self.look.link, self.document) = (0.0, None, 0);
        (self.frozen, self.awake, self.refresh) = (Some(kept), false, None);
    }

    /// Whether the page may go elsewhere without the user. Some never stop.
    pub fn may_wander(&mut self) -> bool {
        if self.wandered.0.elapsed().as_secs() >= 10 {
            self.wandered = (Instant::now(), 0);
        }
        self.wandered.1 += 1;
        self.wandered.1 <= 100
    }

    pub fn url(&self) -> Option<&Url> {
        self.history.get(self.position).map(|e| &e.to.url)
    }

    /// Nobody has looked at it yet, since it came back from the last time.
    pub fn is_unopened(&self) -> bool {
        let nothing = self.site.is_none() && self.opening.is_none() && self.frozen.is_none();
        nothing && self.loading.is_none() && !self.crashed && self.url().is_some()
    }

    pub fn title(&self) -> String {
        if !self.look.title.is_empty() {
            return self.look.title.clone();
        }
        match self.url() {
            Some(u) => u.host_str().unwrap_or(u.as_str()).to_string(),
            None => "Új lap".into(),
        }
    }

    /// Remembers where it comes from, before it goes somewhere else.
    pub fn leaves(&mut self, kind: u8) {
        let key = self.history.get(self.position).map(|e| e.saved.key.clone());
        self.came = (kind, key.unwrap_or_default());
        self.replaced = None;
    }

    /// Something else in place of the current entry.
    pub fn instead(&mut self, to: Navigation) {
        self.leaves(1);
        let e = &mut self.history[self.position];
        let new = Entry::new(to);
        let key = e.saved.key.clone();
        let old = std::mem::replace(e, new);
        e.saved.key = key;
        self.replaced = Some((old.to.url, old.saved));
    }

    /// What a page with this address may know of the history.
    pub fn past(&self, url: &Url) -> History {
        let fits = |e: &&Entry| crate::app::same_origin(&e.to.url, url);
        let before = self.history[..self.position].iter().rev().take_while(fits).count();
        let after = self.history[self.position + 1..].iter().take_while(fits).count();
        let own = self.history[self.position].document;
        let list = &self.history[self.position - before..=self.position + after];
        let past = list.iter().enumerate().map(|(i, e)| Past {
            url: if i == before { url.clone() } else { e.to.url.clone() },
            saved: e.saved.clone(),
            same: i == before || own != 0 && e.document == own,
        });
        let from = list.iter().position(|e| e.saved.key == self.came.1);
        let replaced = self.replaced.clone().filter(|r| crate::app::same_origin(&r.0, url));
        let replaced = replaced.map(|(url, saved)| Past { url, saved, same: false });
        History { length: self.history.len(), past: past.collect(), at: before, kind: self.came.0, from, replaced }
    }

    /// The page keeps something in an entry that belongs to it.
    pub fn save(&mut self, s: Saved) {
        let document = self.document;
        let s = checked(s);
        if let Some(e) = self.history.iter_mut().find(|e| e.saved.key == s.key && e.document == document) {
            e.saved = s;
        }
        self.forget_some();
    }

    /// Only so much is kept; the oldest goes first.
    fn forget_some(&mut self) {
        let mut all: usize = self.history.iter().map(|e| e.saved.data.len()).sum();
        for e in &mut self.history {
            if all <= MAX_ALL_SAVED {
                break;
            }
            all -= std::mem::take(&mut e.saved.data).len();
        }
    }

    /// The page of the current entry is there; all that belonged to it before
    /// belongs to it again.
    pub fn is_here(&mut self, document: u64) {
        let old = std::mem::replace(&mut self.history[self.position].document, document);
        self.history.iter_mut().filter(|e| old != 0 && e.document == old).for_each(|e| e.document = document);
    }

    /// Adds a new entry, discarding everything "forward" of the current one.
    pub fn push(&mut self, to: Navigation) {
        self.leaves(0);
        if let Some(e) = self.history.get_mut(self.position) {
            e.scroll = self.look.scroll;
            self.history.truncate(self.position + 1);
            self.position += 1;
        }
        self.history.push(Entry::new(to));
        // Endless redirect-like clicking must not grow without bound.
        if self.history.len() > 200 {
            self.history.remove(0);
            self.position -= 1;
        }
    }

    /// Tells the page something.
    pub fn tell(&self, i: TabInput) {
        if let Some(s) = &self.site {
            s.tab(self.id, i);
        }
    }

    /// Something that also concerns the page that is still being made.
    pub fn tell_both(&self, i: TabInput) {
        let next = self.opening.as_ref().map(|(s, _)| s);
        let next = next.filter(|n| self.site.as_ref().is_none_or(|s| !Arc::ptr_eq(s, n)));
        if let Some(n) = next {
            n.tab(self.id, i.clone());
        }
        self.tell(i);
    }

    /// Another address for the page that is shown.
    pub fn same_page(&mut self, to: Navigation, state: u64, replace: bool, saved: Saved) {
        let answer = self.history[self.position].answer.clone();
        if replace {
            self.history[self.position].to = to;
        } else {
            self.push(to);
        }
        let document = self.document;
        let e = &mut self.history[self.position];
        (e.answer, e.document, e.state, e.saved) = (answer, document, state, checked(saved));
        self.forget_some();
    }

    /// Takes back the last `push`. Returns false if it was the only entry.
    pub fn undo_push(&mut self) -> bool {
        if self.position == 0 {
            return false;
        }
        self.history.truncate(self.position);
        self.position -= 1;
        true
    }

    pub fn can_go(&self, step: isize) -> bool {
        self.position.checked_add_signed(step).is_some_and(|p| p < self.history.len())
    }

    /// Moves through the history; returns the address to load.
    pub fn go(&mut self, step: isize) -> Option<Url> {
        if !self.can_go(step) {
            return None;
        }
        self.history[self.position].scroll = self.look.scroll;
        self.leaves(2);
        self.position = self.position.checked_add_signed(step)?;
        self.url().cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history() {
        let u = |s: &str| Url::parse(&format!("https://{s}/")).expect("url");
        let mut t = Tab::new(1);
        assert!(!t.can_go(-1) && !t.can_go(1));
        t.push(u("a").into());
        t.push(u("b").into());
        t.look.scroll = 50.0;
        t.push(u("c").into());
        assert_eq!(t.go(-1), Some(u("b")));
        assert_eq!(t.history[t.position].scroll, 50.0);
        assert!(t.can_go(1));
        t.push(u("d").into());
        assert!(!t.can_go(1));
        t.push(u("download").into());
        assert!(t.undo_push() && t.url() == Some(&u("d")));
        assert_eq!(t.go(-2), Some(u("a")));
        assert_eq!(t.go(-1), None);
    }

    /// A page may know the entries of its origin around it, and no others.
    #[test]
    fn past() {
        let u = |s: &str| Url::parse(s).expect("url");
        let mut t = Tab::new(1);
        for s in
            ["https://a.hu/0", "https://b.hu/", "https://a.hu/1", "https://a.hu/2", "https://a.hu/3", "https://c.hu/"]
        {
            t.push(u(s).into());
        }
        assert_eq!(t.past(&u("https://c.hu/x")).past.len(), 1);
        t.go(-2);
        t.is_here(7);
        let h = t.past(&u("https://a.hu/2"));
        assert_eq!((h.at, h.kind, h.from, h.length), (1, 2, None, 6));
        let urls: Vec<&str> = h.past.iter().map(|p| p.url.path()).collect();
        assert_eq!(urls, ["/1", "/2", "/3"]);
        // What the page says about itself, with names and sizes that make no sense.
        t.document = 7;
        let own = h.past[1].saved.key.clone();
        t.save(Saved { key: own.clone(), id: "x".repeat(1000), data: vec![1; 3] });
        assert!(t.history[3].saved.data == [1; 3] && t.history[3].saved.id.len() == 36);
        t.save(Saved { key: h.past[0].saved.key.clone(), id: String::new(), data: vec![2] });
        assert!(t.history[2].saved.data.is_empty());
        t.save(Saved { key: own.clone(), id: String::new(), data: vec![1; MAX_SAVED + 1] });
        assert!(t.history[3].saved.data.is_empty());
        t.same_page(u("https://a.hu/2#x").into(), 5, false, Saved::default());
        assert!(t.history.len() == 5 && t.history[4].document == 7 && t.history[4].saved.key.len() == 36);
        // Loaded again, both still belong together.
        t.is_here(8);
        assert!(t.history[3].document == 8 && t.past(&u("https://a.hu/2")).past.iter().filter(|p| p.same).count() == 2);
        t.instead(u("https://a.hu/9").into());
        assert!(t.history[4].document == 0 && t.came.0 == 1 && !t.history[4].saved.key.is_empty());
        assert!(t.past(&u("https://a.hu/9")).replaced.is_some_and(|r| r.url.path() == "/2"));
        assert!(t.past(&u("https://b.hu/9")).replaced.is_none());
        for _ in 0..12 {
            t.same_page(u("https://a.hu/9").into(), 1, false, Saved { data: vec![0; MAX_SAVED], ..Saved::default() });
        }
        assert!(t.history.iter().map(|e| e.saved.data.len()).sum::<usize>() <= MAX_ALL_SAVED);
    }
}
