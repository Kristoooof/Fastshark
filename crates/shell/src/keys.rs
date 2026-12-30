//! Passkeys for sites. Windows asks the user, by finger, face or number; here
//! is decided for whom.

use crate::capture::{Running, pretends};
use crate::os::{self, Stop};
use crate::proto::{Held, ToSite};
use crate::sites::Site;
use fastshark_engine::Url;
use fastshark_engine::capture::Why;
use fastshark_engine::passkey::{Pretended, Proof, Wish, belongs};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Whether the computer can keep some. That stays so, but the user may set it
/// up at any time.
pub fn are_kept() -> bool {
    static YES: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if YES.get().is_none() && (pretends() || os::keeps_keys()) {
        let _ = YES.set(());
    }
    YES.get().is_some()
}

enum State {
    Asks(Option<Stop>),
    Over,
}

/// Dropping it takes the question away from the screen.
pub struct Question(Arc<Mutex<State>>);

fn lock(s: &Mutex<State>) -> MutexGuard<'_, State> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Question {
    fn drop(&mut self) {
        let state = std::mem::replace(&mut *lock(&self.0), State::Over);
        if let State::Asks(Some(stop)) = state {
            stop();
        }
    }
}

fn ask(w: &Wish, client: Vec<u8>, window: isize, state: &Mutex<State>) -> Result<Proof, Why> {
    static FAKE: Mutex<Option<Pretended>> = Mutex::new(None);
    if pretends() {
        let mut all = FAKE.lock().unwrap_or_else(PoisonError::into_inner);
        let found = all.get_or_insert_default().act(w, client);
        let is_there = w.new.as_ref().is_some_and(|n| n.kinds.contains(&-7));
        return found.ok_or(if is_there { Why::Known } else { Why::Denied });
    }
    let stops = |stop: Stop| {
        let mut s = lock(state);
        match &mut *s {
            State::Asks(how) => *how = Some(stop),
            State::Over => {
                drop(s);
                stop();
            }
        }
    };
    let found = os::use_key(w, client, window, stops);
    // From here on there is nothing to stop.
    if let State::Asks(how) = &mut *lock(state) {
        *how = None;
    }
    found
}

impl Site {
    /// Asks the user for a passkey. `page` is the address that the user sees,
    /// `window` the one that the question belongs to.
    pub fn use_key(self: &Arc<Site>, id: u64, page: &Url, wish: Box<Wish>, window: isize) {
        let mut holds = self.holds();
        if !wish.is_sane() || !belongs(page, &wish.domain) || holds.values().any(|h| h.key.is_some()) {
            drop(holds);
            return self.refuse(id, Why::Denied);
        }
        let client = wish.client(&crate::sites::origin(page));
        let (state, weak) = (Arc::new(Mutex::new(State::Asks(None))), Arc::downgrade(self));
        let own = state.clone();
        let work = move || {
            let found = ask(&wish, client, window, &own);
            let Some(site) = weak.upgrade() else { return };
            site.release(id);
            match found {
                Ok(p) => site.send(ToSite::Grab { id, event: Held::Key(Box::new(p)) }),
                Err(why) => site.refuse(id, why),
            }
        };
        if std::thread::Builder::new().name("keys".into()).spawn(work).is_err() {
            drop(holds);
            return self.refuse(id, Why::Denied);
        }
        let mut running = Running::default();
        running.key = Some(Question(state));
        holds.insert(id, running);
    }
}
