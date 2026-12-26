//! One browser tab: its history, and which process shows the page.

use crate::freeze::{self, Kept};
use crate::proto::{Look, TabInput, ToSite};
use crate::sites::Site;
use crate::wire::Blob;
use fastshark_engine::script::DialogKind;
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
}

/// A question of the page, waiting for the user.
pub struct Dialog {
    pub id: u64,
    pub kind: DialogKind,
    pub text: String,
    pub field: TextField,
    /// A server asks for a name and this password.
    pub login: Option<(Url, TextField)>,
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
    fn new(to: Navigation) -> Entry {
        Entry { to, scroll: 0.0, answer: None, document: 0, state: 0 }
    }
}

pub struct Tab {
    pub id: u64,
    pub history: Vec<Entry>,
    pub position: usize,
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
            site: None,
            opening: None,
            crashed: false,
            why: String::new(),
            awake: false,
            look: Look::default(),
            scripted: false,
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

    /// Adds a new entry, discarding everything "forward" of the current one.
    pub fn push(&mut self, to: Navigation) {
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
    pub fn same_page(&mut self, to: Navigation, state: u64, replace: bool) {
        let answer = self.history[self.position].answer.clone();
        if replace {
            self.history[self.position].to = to;
        } else {
            self.push(to);
        }
        let document = self.document;
        let e = &mut self.history[self.position];
        (e.answer, e.document, e.state) = (answer, document, state);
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
}
