//! Notifications of pages: who may show some, and what happens when the user
//! chooses one. How they look is up to the system ([`crate::os::notes`]).

use crate::proto::{Held, ToSite};
use crate::sites::{Site, origin};
use fastshark_engine::Url;
use fastshark_engine::capture::{Note, Why};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A page may open a tab for so long after its notification was chosen.
const FRESH: Duration = Duration::from_secs(10);
/// All that are shown at the same time.
const MOST: usize = 100;
const MOST_CHOICES: usize = 5000;
const FILE: &str = "notifications.txt";

/// What the system says about one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Shown,
    Clicked,
    Closed,
    #[cfg_attr(not(windows), expect(dead_code, reason = "only that system says it"))]
    Failed,
}

#[derive(Default)]
struct All {
    file: Option<PathBuf>,
    choices: BTreeMap<String, bool>,
    /// By the process of the page and its number there: the number of the system.
    live: HashMap<(u64, u64), u64>,
    chosen: Option<(String, Instant)>,
}

static ALL: Mutex<Option<All>> = Mutex::new(None);

fn all() -> MutexGuard<'static, Option<All>> {
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn with<T>(f: impl FnOnce(&mut All) -> T) -> T {
    f(all().get_or_insert_default())
}

/// `igen https://…` or `nem https://…` in each line.
fn parse(text: &str) -> BTreeMap<String, bool> {
    let one = |l: &str| {
        let (word, origin) = l.split_once(' ')?;
        let is_good = origin.starts_with("http") && !origin.contains(char::is_whitespace);
        is_good.then(|| (origin.to_string(), word == "igen"))
    };
    text.lines().filter_map(one).take(MOST_CHOICES).collect()
}

/// Reads what the user has decided before.
pub fn open(folder: &Path) {
    let file = folder.join(FILE);
    let choices = parse(&std::fs::read_to_string(&file).unwrap_or_default());
    with(|a| (a.file, a.choices) = (Some(file), choices));
}

pub fn choice(origin: &str) -> Option<bool> {
    with(|a| a.choices.get(origin).copied())
}

pub fn choices() -> Vec<(String, bool)> {
    with(|a| a.choices.iter().map(|(o, y)| (o.clone(), *y)).collect())
}

/// `None` forgets what was decided.
pub fn choose(origin: &str, may: Option<bool>) {
    with(|a| {
        match may {
            Some(m) if a.choices.len() < MOST_CHOICES => drop(a.choices.insert(origin.into(), m)),
            _ => drop(a.choices.remove(origin)),
        }
        let one = |(o, y): (&String, &bool)| format!("{} {o}\n", if *y { "igen" } else { "nem" });
        let text: String = a.choices.iter().map(one).collect();
        if let Some(Err(e)) = a.file.as_ref().map(|f| crate::profile::write(f, &text)) {
            eprintln!("fastshark: {FILE}: {e}");
        }
    });
}

/// Whether a page may open a tab, because its notification was just chosen.
/// That is good for one.
pub fn may_visit(page: &Url) -> bool {
    let of = origin(page);
    with(|a| a.chosen.take_if(|(o, t)| *o == of && t.elapsed() < FRESH).is_some())
}

/// Shows one, if the page may. `chosen` is called when the user clicks on it.
pub fn show(site: &Arc<Site>, id: u64, page: &Url, note: &Note, chosen: impl Fn() + Send + Sync + 'static) {
    let (of, key) = (origin(page), (site.id, id));
    if choice(&of) != Some(true) || with(|a| a.live.len() >= MOST || a.live.contains_key(&key)) {
        return site.refuse(id, Why::Denied);
    }
    let weak = Arc::downgrade(site);
    let from = of.clone();
    let tell = move |w: What| {
        let event = match w {
            What::Shown => Held::Allowed(None, None),
            What::Clicked => Held::Clicked,
            What::Closed => Held::Ended(false),
            What::Failed => Held::Refused(4),
        };
        if w == What::Clicked {
            with(|a| a.chosen = Some((from.clone(), Instant::now())));
        }
        if matches!(w, What::Closed | What::Failed) {
            with(|a| a.live.remove(&key));
        }
        if let Some(s) = weak.upgrade() {
            s.send(ToSite::Grab { id, event });
        }
        if w == What::Clicked {
            chosen();
        }
    };
    // Nobody may pretend to be somebody else.
    let who = page.host_str().unwrap_or(&of).to_string();
    match crate::os::notes::show(note, &who, Arc::new(tell)) {
        Some(n) => with(|a| {
            a.live.insert(key, n);
        }),
        None => site.refuse(id, Why::Unable),
    }
}

/// The page does not want it any more.
pub fn end(site: u64, id: u64) {
    let old = with(|a| a.live.remove(&(site, id)));
    if let Some(n) = old {
        crate::os::notes::close(n);
    }
}

/// Shows one without a sound for a moment, and tells what the system said.
pub fn try_out() -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let tell = move |w| {
        let _ = tx.lock().unwrap_or_else(PoisonError::into_inner).send(w);
    };
    let note = Note { title: "Próba".into(), body: "Fastshark".into(), silent: true, ..Default::default() };
    let Some(n) = crate::os::notes::show(&note, "próba", Arc::new(tell)) else {
        return "értesítés: ezen a rendszeren nincs".into();
    };
    let first = rx.recv_timeout(Duration::from_secs(5));
    crate::os::notes::close(n);
    format!("értesítés: {}", if first == Ok(What::Shown) { "a rendszer megmutatja" } else { "a rendszer nem fogadta" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions() {
        let text = "igen https://a.hu\nnem https://b.hu\nx\n\nigen valami\nnem https://c.hu x\n";
        let got = parse(text);
        assert_eq!(
            got.into_iter().collect::<Vec<_>>(),
            [("https://a.hu".into(), true), ("https://b.hu".into(), false)]
        );
        let page = |s: &str| Url::parse(s).expect("an address");
        with(|a| a.chosen = Some(("https://a.hu".into(), Instant::now())));
        assert!(
            !may_visit(&page("https://b.hu/"))
                && may_visit(&page("https://a.hu/x"))
                && !may_visit(&page("https://a.hu/"))
        );
    }
}
