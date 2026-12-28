//! Pages the user has seen: to find them again, and to complete what is typed
//! into the address field. It stays on this computer.

use fastshark_engine::Url;
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub struct Visit {
    pub url: Url,
    pub title: String,
    /// The last time, in seconds.
    pub time: i64,
    pub count: u32,
}

#[derive(Default)]
pub struct History {
    /// The last one at the end.
    all: Vec<Visit>,
    is_new: bool,
}

const MOST: usize = 5000;
const DAY: i64 = 86_400;

/// Small letters without accents.
fn fold(s: &str) -> String {
    let one = |c: char| match c {
        'á' | 'à' | 'â' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'ő' => 'o',
        'ú' | 'ù' | 'û' | 'ü' | 'ű' => 'u',
        c => c,
    };
    s.chars().flat_map(char::to_lowercase).map(one).collect()
}

/// The address as people type it.
fn short(u: &Url) -> &str {
    let s = u.as_str();
    let s = s.split_once("://").map_or(s, |s| s.1);
    s.strip_prefix("www.").unwrap_or(s)
}

impl History {
    pub fn load(text: &str) -> History {
        let one = |l: &str| {
            let mut parts = l.splitn(4, '\t');
            let (time, count) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
            Some(Visit { time, count, url: Url::parse(parts.next()?).ok()?, title: parts.next()?.into() })
        };
        let mut all: Vec<Visit> = text.lines().filter_map(one).collect();
        all.sort_by_key(|v| v.time);
        History { all, is_new: false }
    }

    /// The text for the file, if there is something new.
    pub fn unsaved(&mut self) -> Option<String> {
        std::mem::take(&mut self.is_new).then(|| {
            let mut out = String::new();
            for v in &self.all {
                let _ = writeln!(out, "{}\t{}\t{}\t{}", v.time, v.count, v.url, v.title);
            }
            out
        })
    }

    /// The user has gone to a page.
    pub fn add(&mut self, url: &Url, time: i64) {
        if !matches!(url.scheme(), "http" | "https") || url.as_str().len() > 2000 {
            return;
        }
        let mut url = url.clone();
        url.set_fragment(None);
        // Nobody should find a password there.
        let _ = (url.set_username(""), url.set_password(None));
        let old = self.all.iter().rposition(|v| v.url == url).map(|i| self.all.remove(i));
        let mut v = old.unwrap_or(Visit { url, title: String::new(), time, count: 0 });
        // Loading it again is not another visit.
        v.count = v.count.saturating_add(u32::from(v.count == 0 || time - v.time > 60));
        v.time = time;
        self.all.push(v);
        if self.all.len() > MOST {
            self.all.drain(..self.all.len() - MOST);
        }
        self.is_new = true;
    }

    /// The page that was opened a moment ago says what it is called.
    pub fn name(&mut self, url: &Url, title: &str) {
        let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
        let is_it = |v: &&mut Visit| short(&v.url) == short(url).split('#').next().unwrap_or_default();
        if let Some(v) = self.all.iter_mut().rev().take(50).find(is_it)
            && !title.is_empty()
            && v.title != title
        {
            v.title = title;
            self.is_new = true;
        }
    }

    pub fn remove(&mut self, url: Option<&Url>) {
        let n = self.all.len();
        self.all.retain(|v| url.is_some_and(|u| v.url != *u));
        self.is_new |= self.all.len() != n;
    }

    /// The last ones first. Every word has to be in the address or the title.
    pub fn find<'h>(&'h self, query: &str) -> impl Iterator<Item = &'h Visit> {
        let words: Vec<String> = fold(query).split_whitespace().map(str::to_string).collect();
        self.all.iter().rev().filter(move |v| {
            let text = if words.is_empty() { String::new() } else { fold(&format!("{} {}", v.url, v.title)) };
            words.iter().all(|w| text.contains(w))
        })
    }

    /// What the user may mean by the beginning of an address or a title.
    pub fn suggest(&self, typed: &str, now: i64, most: usize) -> Vec<Visit> {
        let typed = fold(typed.trim());
        let typed = typed.split_once("://").map_or(typed.as_str(), |t| t.1);
        let typed = typed.strip_prefix("www.").unwrap_or(typed);
        if typed.is_empty() {
            return Vec::new();
        }
        let worth = |v: &Visit| {
            let begins = fold(short(&v.url)).starts_with(typed);
            let in_title = fold(&v.title).split_whitespace().any(|w| w.starts_with(typed));
            let place = if begins {
                20.0
            } else if in_title {
                8.0
            } else {
                0.0
            };
            // A page of today counts more than one of last month, and the
            // front page of a site more than one deep inside.
            let age = (now - v.time).max(0) as f64 / DAY as f64;
            let front = if v.url.path() == "/" && v.url.query().is_none() { 4.0 } else { 0.0 };
            place + front + 3.0 * f64::from(v.count).ln_1p() - 2.0 * age.ln_1p()
        };
        let mut found: Vec<(f64, &Visit)> = self.find(typed).map(|v| (worth(v), v)).collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        found.into_iter().take(most).map(|f| f.1.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("url")
    }

    #[test]
    fn finding_pages_again() {
        let mut h = History::default();
        for (u, title, t) in [
            ("https://www.pelda.hu/", "Példa kezdőlap", 100),
            ("https://www.pelda.hu/hirek/1#resz", "Őszi hírek", 200),
            ("https://masik.hu/pelda", "Másik", 300),
            ("https://www.pelda.hu/", "Példa kezdőlap", 400),
            ("https://www.pelda.hu/", "Példa kezdőlap", 410),
            ("https://nev:titok@zart.hu/", "Zárt", 420),
        ] {
            h.add(&url(u), t);
            h.name(&url(u), title);
        }
        h.add(&url("fastshark://start"), 500);
        let names = |l: Vec<Visit>| l.iter().map(|v| v.url.to_string()).collect::<Vec<_>>();
        let all: Vec<Visit> = h.find("").cloned().collect();
        assert_eq!(
            names(all.clone()),
            ["https://zart.hu/", "https://www.pelda.hu/", "https://masik.hu/pelda", "https://www.pelda.hu/hirek/1"]
        );
        assert_eq!((all[1].count, all[1].title.as_str()), (2, "Példa kezdőlap"));
        assert_eq!(names(h.find("oszi HIREK").cloned().collect()), ["https://www.pelda.hu/hirek/1"]);
        assert_eq!(names(h.suggest("pel", 500, 2)), ["https://www.pelda.hu/", "https://www.pelda.hu/hirek/1"]);
        assert_eq!(names(h.suggest("https://www.masik", 500, 5)), ["https://masik.hu/pelda"]);
        assert!(h.suggest(" ", 500, 5).is_empty());
        let text = h.unsaved().expect("new");
        assert!(h.unsaved().is_none());
        let mut again = History::load(&(text + "rossz sor\n1\tx\n"));
        assert_eq!(again.find("").cloned().collect::<Vec<_>>(), all);
        again.remove(Some(&url("https://masik.hu/pelda")));
        assert_eq!((again.find("").count(), again.unsaved().is_some()), (3, true));
        again.remove(None);
        assert_eq!(again.unsaved().as_deref(), Some(""));
    }
}
