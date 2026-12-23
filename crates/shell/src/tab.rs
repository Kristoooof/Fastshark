//! One browser tab: history, scroll position and the page it shows.

use fastshark_engine::layout::Scrolls;
use fastshark_engine::script::storage::Storage;
use fastshark_engine::script::{DialogKind, Input, Script};
use fastshark_engine::select::Place;
use fastshark_engine::session::{Session, TextField};
use fastshark_engine::{Navigation, Page, Url, View};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

pub struct Entry {
    pub to: Navigation,
    pub scroll: f32,
    /// The answer to a form is kept, because asking for it again would send
    /// the form again.
    pub answer: Option<Arc<Page>>,
    /// Number of the load that brought the page. Entries of the same page
    /// differ in their fragment, or in what a script put there.
    pub document: u64,
    /// Number of the state that a script saved with the entry.
    pub state: u64,
}

/// A question of the page, waiting for the user.
pub struct Dialog {
    pub kind: DialogKind,
    pub text: String,
    pub field: TextField,
    pub answer: Sender<Option<String>>,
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
    pub page: Option<Arc<Page>>,
    /// Dropped when the tab stays in the background; rebuilt in milliseconds.
    pub view: Option<View>,
    pub scroll: f32,
    /// Scrolled boxes inside the page.
    pub scrolls: Scrolls,
    pub session: Session,
    /// Runs the scripts of the page, if it has any.
    pub script: Option<Script>,
    /// Number of the load that brought the page.
    pub document: u64,
    /// The scripts have finished loading the page.
    pub complete: bool,
    pub dialog: Option<Dialog>,
    /// `sessionStorage`.
    pub storage: Arc<Storage>,
    /// The user did something here; scripts may do more right after that.
    pub touched: Option<Instant>,
    /// Number of the load in progress; answers to older ones are ignored.
    pub loading: Option<u64>,
    /// The page asked to go somewhere by itself.
    pub refresh: Option<(Instant, Url)>,
    /// Where selecting started and where it is now.
    pub selection: Option<(Place, Place)>,
    pub hidden_since: Instant,
}

impl Tab {
    pub fn new(id: u64) -> Tab {
        Tab {
            id,
            history: Vec::new(),
            position: 0,
            page: None,
            view: None,
            scroll: 0.0,
            scrolls: Scrolls::new(),
            session: Session::default(),
            script: None,
            document: 0,
            complete: true,
            dialog: None,
            storage: Default::default(),
            touched: None,
            loading: None,
            refresh: None,
            selection: None,
            hidden_since: Instant::now(),
        }
    }

    pub fn url(&self) -> Option<&Url> {
        self.history.get(self.position).map(|e| &e.to.url)
    }

    pub fn title(&self) -> String {
        let title = self.page.as_ref().map(|p| p.title.as_str()).unwrap_or_default();
        if !title.is_empty() {
            return title.to_string();
        }
        match self.url() {
            Some(u) => u.host_str().unwrap_or(u.as_str()).to_string(),
            None => "Új lap".into(),
        }
    }

    /// Adds a new entry, discarding everything "forward" of the current one.
    pub fn push(&mut self, to: Navigation) {
        if let Some(e) = self.history.get_mut(self.position) {
            e.scroll = self.scroll;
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

    pub fn tell(&self, i: Input) {
        if let Some(s) = &self.script {
            s.send(i);
        }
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
        self.history[self.position].scroll = self.scroll;
        self.position = self.position.checked_add_signed(step)?;
        self.url().cloned()
    }

    pub fn max_scroll(&self, viewport_height: f32) -> f32 {
        self.view.as_ref().map_or(0.0, |v| (v.layout.height - viewport_height).max(0.0))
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
        t.scroll = 50.0;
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
