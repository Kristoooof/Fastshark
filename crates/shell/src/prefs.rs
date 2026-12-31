//! What the user has chosen on the page `fastshark://settings`.

use fastshark_engine::Url;
use std::fmt::Write;
use std::time::Duration;

/// Names of search engines with the address before the question.
pub const ENGINES: [(&str, &str, &str); 5] = [
    // This page works without scripts.
    ("duckduckgo", "DuckDuckGo", "https://html.duckduckgo.com/html/"),
    ("google", "Google", "https://www.google.com/search"),
    ("bing", "Bing", "https://www.bing.com/search"),
    ("brave", "Brave", "https://search.brave.com/search"),
    ("ecosia", "Ecosia", "https://www.ecosia.org/search"),
];
/// Minutes after which a tab in the background is frozen, or 0 for never.
pub const RESTS: [u32; 5] = [5, 10, 30, 120, 0];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Prefs {
    /// Place in `ENGINES`.
    pub search: usize,
    pub rest: u32,
    /// Begins with the tabs of the last time.
    pub restores: bool,
    pub keeps_history: bool,
    /// Dark pages, or light ones, or as the system does.
    pub dark: Option<bool>,
    /// Says to sites that it is Firefox. Only to try whether that helps.
    pub borrowed: bool,
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs { search: 0, rest: 10, restores: false, keeps_history: true, dark: None, borrowed: false }
    }
}

impl Prefs {
    pub fn load(text: &str) -> Prefs {
        let mut p = Prefs::default();
        text.lines().filter_map(|l| l.split_once('=')).for_each(|(k, v)| p.set(k, v));
        p
    }

    pub fn to_text(self) -> String {
        let yes = |b: bool| if b { "igen" } else { "nem" };
        let mut out = format!("search={}\nrest={}\n", ENGINES[self.search].0, self.rest);
        let _ = write!(out, "restores={}\nhistory={}\n", yes(self.restores), yes(self.keeps_history));
        let _ = writeln!(out, "look={}\nname={}", self.look(), self.name());
        out
    }

    /// Anything unknown changes nothing.
    pub fn set(&mut self, name: &str, value: &str) {
        let yes = match value {
            "igen" => Some(true),
            "nem" => Some(false),
            _ => None,
        };
        match name {
            "search" => self.search = ENGINES.iter().position(|e| e.0 == value).unwrap_or(self.search),
            "rest" => self.rest = value.parse().ok().filter(|r| RESTS.contains(r)).unwrap_or(self.rest),
            "restores" => self.restores = yes.unwrap_or(self.restores),
            "look" => {
                self.dark = match value {
                    "rendszer" => None,
                    "sotet" => Some(true),
                    "vilagos" => Some(false),
                    _ => self.dark,
                }
            }
            "name" => {
                self.borrowed = match value {
                    "fastshark" => false,
                    "firefox" => true,
                    _ => self.borrowed,
                }
            }
            "history" => self.keeps_history = yes.unwrap_or(self.keeps_history),
            _ => {}
        }
    }

    pub fn name(&self) -> &'static str {
        if self.borrowed { "firefox" } else { "fastshark" }
    }

    pub fn look(&self) -> &'static str {
        match self.dark {
            None => "rendszer",
            Some(true) => "sotet",
            Some(false) => "vilagos",
        }
    }

    pub fn rest_after(&self) -> Duration {
        const MINUTE: u64 = 60;
        // Nobody waits a year.
        Duration::from_secs(if self.rest == 0 { 365 * 24 * 60 } else { self.rest.into() } * MINUTE)
    }

    pub fn search_for(&self, what: &str) -> Url {
        let mut u = Url::parse(ENGINES[self.search].2).expect("constant address");
        u.query_pairs_mut().append_pair("q", what);
        u
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_survive() {
        let mut p = Prefs::default();
        for (k, v) in [
            ("search", "google"),
            ("rest", "0"),
            ("restores", "igen"),
            ("history", "nem"),
            ("look", "sotet"),
            ("name", "firefox"),
        ] {
            p.set(k, v);
        }
        assert_eq!(
            p,
            Prefs { search: 1, rest: 0, restores: true, keeps_history: false, dark: Some(true), borrowed: true }
        );
        assert_eq!(Prefs::load(&p.to_text()), p);
        // What nobody can choose.
        for (k, v) in [
            ("search", "x"),
            ("rest", "7"),
            ("rest", "-1"),
            ("restores", ""),
            ("look", "x"),
            ("name", "chrome"),
            ("x", "igen"),
        ] {
            p.set(k, v);
        }
        assert_eq!(Prefs::load(&(p.to_text() + "rossz\n=\nrest=9999999999999\n")), p);
        assert_eq!(p.search_for("a b&c").as_str(), "https://www.google.com/search?q=a+b%26c");
        assert!(ENGINES.iter().all(|e| Url::parse(e.2).is_ok()) && p.rest_after() > Prefs::default().rest_after());
    }
}
