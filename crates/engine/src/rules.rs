//! `Content-Security-Policy`: what a page forbids itself, so that code of
//! others that has slipped in cannot do any harm.

use crate::dom::{Document, NodeId};
use crate::net::encode_base64;
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock};
use url::Url;

/// What is asked for. The names are those that reports use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Script,
    Handler,
    Eval,
    Style,
    Image,
    Font,
    Media,
    Connect,
    Frame,
    Object,
    Worker,
    Form,
    Base,
}

impl What {
    fn name(self) -> &'static str {
        self.names()[0]
    }

    /// The directives that say something about it. The first one that there is
    /// counts.
    fn names(self) -> &'static [&'static str] {
        match self {
            What::Script => &["script-src-elem", "script-src", "default-src"],
            What::Handler => &["script-src-attr", "script-src", "default-src"],
            What::Eval => &["script-src", "default-src"],
            What::Style => &["style-src-elem", "style-src", "default-src"],
            What::Image => &["img-src", "default-src"],
            What::Font => &["font-src", "default-src"],
            What::Media => &["media-src", "default-src"],
            What::Connect => &["connect-src", "default-src"],
            What::Frame => &["frame-src", "child-src", "default-src"],
            What::Object => &["object-src", "default-src"],
            What::Worker => &["worker-src", "child-src", "script-src", "default-src"],
            What::Form => &["form-action"],
            What::Base => &["base-uri"],
        }
    }
}

/// The element that asks, if there is one.
#[derive(Clone, Copy, Default)]
pub struct Asker<'a> {
    pub place: Option<(&'a Document, NodeId)>,
    /// It is in the markup of the page, and no script has made it.
    pub written: bool,
}

impl Asker<'_> {
    fn nonce(&self) -> Option<&str> {
        let (doc, n) = self.place?;
        doc.attr(n, "nonce").map(str::trim).filter(|n| !n.is_empty())
    }
}

/// Something that was not allowed.
#[derive(Clone, Debug, PartialEq)]
pub struct Violation {
    pub directive: &'static str,
    /// An address, or `inline` and the like.
    pub blocked: String,
    pub policy: String,
    /// It was only reported.
    pub harmless: bool,
    pub sample: String,
    pub node: Option<NodeId>,
}

#[derive(Debug)]
struct Policy {
    text: String,
    directives: Vec<(String, Vec<String>)>,
    harmless: bool,
    /// The element that has brought it. It only counts for what comes after.
    from: Option<NodeId>,
}

/// More are not kept, because a page could ask for ever.
const MOST: usize = 100;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// All policies of a page.
#[derive(Debug, Default)]
pub struct Rules {
    list: RwLock<Vec<Policy>>,
    count: AtomicUsize,
    own: Option<Url>,
    news: Mutex<Vec<Violation>>,
    has_news: AtomicBool,
    /// The last `<base>` that was forbidden.
    last: Mutex<String>,
}

impl Rules {
    /// From the headers `Content-Security-Policy` and the one that only wants
    /// reports.
    pub fn new(own: &Url, enforced: &str, reported: &str) -> Rules {
        let r = Rules { own: Some(own.clone()), ..Rules::default() };
        enforced.split(',').for_each(|p| r.add(p, false, None));
        reported.split(',').for_each(|p| r.add(p, true, None));
        r
    }

    /// The same for a page or a worker without an address of its own.
    pub fn handed_on(&self) -> Rules {
        let r = Rules { own: self.own.clone(), ..Rules::default() };
        for p in self.list.read().unwrap_or_else(PoisonError::into_inner).iter() {
            r.add(&p.text, p.harmless, None);
        }
        r
    }

    fn add(&self, text: &str, harmless: bool, from: Option<NodeId>) {
        let mut directives: Vec<(String, Vec<String>)> = Vec::new();
        for d in text.split(';') {
            let mut words = d.split_ascii_whitespace();
            let Some(name) = words.next().map(str::to_ascii_lowercase) else { continue };
            // These are only for headers.
            let is_wrong = from.is_some() && matches!(&*name, "frame-ancestors" | "report-uri" | "sandbox");
            if !is_wrong && directives.iter().all(|d| d.0 != name) {
                directives.push((name, words.map(str::to_string).collect()));
            }
        }
        if directives.is_empty() {
            return;
        }
        let mut list = self.list.write().unwrap_or_else(PoisonError::into_inner);
        if list.len() < MOST && from.is_none_or(|f| list.iter().all(|p| p.from != Some(f))) {
            list.push(Policy { text: text.trim().to_string(), directives, harmless, from });
            self.count.store(list.len(), Ordering::Release);
        }
    }

    /// A `<meta>` in the head may bring one, too.
    pub fn look_at(&self, doc: &Document, n: NodeId) {
        let is_one = doc.tag(n) == Some("meta")
            && doc.attr(n, "http-equiv").is_some_and(|h| h.trim().eq_ignore_ascii_case("content-security-policy"))
            && doc.closest(n, "head").is_some();
        if let Some(text) = doc.attr(n, "content").filter(|_| is_one) {
            self.add(text, false, Some(n));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count.load(Ordering::Acquire) == 0
    }

    /// The same as markup, for a page that gets the rules of this one.
    pub fn to_html(&self) -> String {
        let list = self.list.read().unwrap_or_else(PoisonError::into_inner);
        let quoted = |t: &str| t.replace('&', "&amp;").replace('"', "&quot;");
        list.iter()
            .filter(|p| !p.harmless)
            .map(|p| format!("<meta http-equiv=content-security-policy content=\"{}\">", quoted(&p.text)))
            .collect()
    }

    /// Goes through the policies. `is_fine` says whether a list of sources
    /// lets it pass.
    fn check(
        &self,
        what: What,
        who: Asker,
        blocked: &str,
        sample: &str,
        is_fine: impl Fn(&[String], &Url) -> bool,
    ) -> bool {
        if self.is_empty() {
            return true;
        }
        let Some(own) = &self.own else { return true };
        let list = self.list.read().unwrap_or_else(PoisonError::into_inner);
        let mut allowed = true;
        for p in list.iter() {
            if let (Some(from), Some((doc, n))) = (p.from, who.place)
                && who.written
                && doc.deep(Document::ROOT).into_iter().find(|x| *x == from || *x == n) == Some(n)
            {
                continue;
            }
            let found = what.names().iter().find_map(|n| p.directives.iter().find(|d| d.0 == *n));
            let Some((_, sources)) = found else { continue };
            if is_fine(sources, own) {
                continue;
            }
            allowed &= p.harmless;
            let wants = sources.iter().any(|s| s.eq_ignore_ascii_case("'report-sample'"));
            let mut news = lock(&self.news);
            // This is asked for again and again.
            let is_old = what == What::Base && std::mem::replace(&mut *lock(&self.last), blocked.into()) == blocked;
            if news.len() < MOST && !is_old {
                news.push(Violation {
                    directive: what.name(),
                    blocked: blocked.to_string(),
                    policy: p.text.clone(),
                    harmless: p.harmless,
                    sample: if wants {
                        sample.chars().take(40).collect::<String>().trim_end().to_string()
                    } else {
                        String::new()
                    },
                    node: who.place.map(|p| p.1).filter(|_| blocked == "inline"),
                });
                self.has_news.store(true, Ordering::Release);
            }
        }
        allowed
    }

    pub fn allows(&self, what: What, url: &Url) -> bool {
        self.allows_for(what, Asker::default(), url)
    }

    /// Something with an address of its own.
    pub fn allows_for(&self, what: What, who: Asker, url: &Url) -> bool {
        // Of the pages of others only their origin is told.
        let is_own = self.own.as_ref().is_some_and(|o| o.origin() == url.origin());
        let blocked = if what == What::Frame && !is_own { url.origin().ascii_serialization() } else { shown(url) };
        self.check(what, who, &blocked, "", |sources, own| {
            let has = |k: &str| sources.iter().any(|s| s.eq_ignore_ascii_case(k));
            let trusts =
                matches!(what, What::Script | What::Style) && who.nonce().is_some_and(|n| has_nonce(sources, n));
            if trusts || matches!(what, What::Script | What::Worker) && has("'strict-dynamic'") {
                return trusts || !who.written;
            }
            sources.iter().any(|s| matches(s, url, own))
        })
    }

    /// Code or styles that stand in the page itself.
    pub fn allows_text(&self, what: What, who: Asker, text: &str) -> bool {
        self.check(what, who, "inline", text, |sources, _| {
            let has = |k: &str| sources.iter().any(|s| s.eq_ignore_ascii_case(k));
            let is_strict = sources.iter().any(|s| is_nonce(s) || hash_of(s).is_some());
            if what != What::Handler && who.nonce().is_some_and(|n| has_nonce(sources, n)) {
                return true;
            }
            if (what != What::Handler || has("'unsafe-hashes'")) && has_hash(sources, text) {
                return true;
            }
            let is_dynamic = what != What::Style && has("'strict-dynamic'");
            // Scripts that are trusted may bring others, but not as text in the markup.
            if is_dynamic && what == What::Script && !who.written {
                return true;
            }
            has("'unsafe-inline'") && !is_strict && !is_dynamic
        })
    }

    /// A part of a module, which comes along with it.
    pub fn allows_import(&self, url: &Url) -> bool {
        self.check(What::Script, Asker::default(), &shown(url), "", |sources, own| {
            // Those that name scripts trust them with what they need.
            let trusts = |s: &String| is_nonce(s) || s.eq_ignore_ascii_case("'strict-dynamic'");
            sources.iter().any(|s| trusts(s) || matches(s, url, own))
        })
    }

    /// Text that becomes code, or bytes that do.
    pub fn allows_eval(&self, bytes: bool, text: &str) -> bool {
        let blocked = if bytes { "wasm-eval" } else { "eval" };
        self.check(What::Eval, Asker::default(), blocked, text, |sources, _| {
            let has = |k: &str| sources.iter().any(|s| s.eq_ignore_ascii_case(k));
            has("'unsafe-eval'") || bytes && has("'wasm-unsafe-eval'")
        })
    }

    /// The sources of the directive that forbids `eval`, for the message.
    pub fn about_eval(&self) -> String {
        let list = self.list.read().unwrap_or_else(PoisonError::into_inner);
        let one = |p: &Policy| {
            let d = What::Eval.names().iter().find_map(|n| p.directives.iter().find(|d| d.0 == *n))?;
            Some(format!("{} {}", d.0, d.1.join(" ")))
        };
        list.iter().filter(|p| !p.harmless).find_map(one).unwrap_or_default()
    }

    /// What was forbidden since the last time.
    pub fn news(&self) -> Vec<Violation> {
        if !self.has_news.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        std::mem::take(&mut lock(&self.news))
    }
}

/// An address as reports have it.
fn shown(url: &Url) -> String {
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return url.scheme().to_string();
    }
    let mut u = url.clone();
    u.set_fragment(None);
    let _ = (u.set_username(""), u.set_password(None));
    u.into()
}

fn quoted<'a>(source: &'a str, start: &str) -> Option<&'a str> {
    let inner = source.strip_prefix('\'')?.strip_suffix('\'')?;
    inner.get(..start.len()).filter(|s| s.eq_ignore_ascii_case(start))?;
    inner.get(start.len()..)
}

fn is_nonce(source: &str) -> bool {
    quoted(source, "nonce-").is_some()
}

fn has_nonce(sources: &[String], nonce: &str) -> bool {
    sources.iter().any(|s| quoted(s, "nonce-") == Some(nonce))
}

fn hash_of(source: &str) -> Option<(u32, &str)> {
    [256, 384, 512].into_iter().find_map(|n| Some((n, quoted(source, &format!("sha{n}-"))?)))
}

fn has_hash(sources: &[String], text: &str) -> bool {
    sources.iter().filter_map(|s| hash_of(s)).any(|(n, wanted)| {
        let own = match n {
            256 => encode_base64(&Sha256::digest(text)),
            384 => encode_base64(&Sha384::digest(text)),
            _ => encode_base64(&Sha512::digest(text)),
        };
        own == wanted.replace('-', "+").replace('_', "/")
    })
}

/// Whether what is asked for may stand for the scheme in a source, which may be
/// less secure.
fn fits(wanted: &str, scheme: &str) -> bool {
    wanted == scheme
        || matches!((wanted, scheme), ("http", "https" | "ws" | "wss") | ("ws", "wss" | "http" | "https"))
        || (wanted, scheme) == ("https", "wss")
        || (wanted, scheme) == ("wss", "https")
}

fn matches(source: &str, url: &Url, own: &Url) -> bool {
    let is_web = matches!(url.scheme(), "http" | "https" | "ws" | "wss");
    if source == "*" {
        return is_web || url.scheme() == own.scheme();
    }
    if source.eq_ignore_ascii_case("'self'") {
        let same_port =
            url.port_or_known_default() == own.port_or_known_default() || url.port().is_none() && own.port().is_none();
        return url.origin() == own.origin() && is_web
            || url.host().is_some() && url.host() == own.host() && same_port && fits(own.scheme(), url.scheme());
    }
    if source.starts_with('\'') {
        return false;
    }
    if let Some(scheme) = source.strip_suffix(':').filter(|s| !s.contains(['/', '.', ':'])) {
        return fits(&scheme.to_ascii_lowercase(), url.scheme());
    }
    let (scheme, rest) = match source.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => (own.scheme().to_string(), source),
    };
    if !is_web || !fits(&scheme, url.scheme()) {
        return false;
    }
    let (place, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    let (host, port) = match place.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (place, None),
    };
    let (host, own_host) = (host.to_ascii_lowercase(), url.host_str().unwrap_or_default());
    let fits_host = match host.strip_prefix("*.") {
        Some(end) => own_host.strip_suffix(end).is_some_and(|start| start.ends_with('.') && start.len() > 1),
        None => host == "*" || host == own_host,
    };
    let fits_port = match port {
        Some("*") => true,
        Some(p) => {
            url.port_or_known_default().is_some_and(|u| p.parse() == Ok(u))
                || p == "80" && url.port_or_known_default() == Some(443)
        }
        None => url.port().is_none(),
    };
    let decoded = |p: &str| crate::net::percent_decode(p);
    let fits_path = match path.split(['?', '#']).next().unwrap_or_default() {
        "" | "/" => true,
        p if p.ends_with('/') => decoded(url.path()).starts_with(&decoded(p)),
        p => decoded(url.path()) == decoded(p),
    };
    fits_host && fits_port && fits_path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).expect("address")
    }

    #[test]
    fn sources() {
        let own = url("https://a.hu/x");
        let may = |source: &str, u: &str| matches(source, &url(u), &own);
        for (source, u) in [
            ("*", "http://b.hu/"),
            ("'self'", "https://a.hu/y"),
            ("'SELF'", "wss://a.hu/y"),
            ("https:", "https://b.hu/"),
            ("http:", "https://b.hu/"),
            ("data:", "data:,x"),
            ("b.hu", "https://b.hu/x?y"),
            ("*.b.hu", "https://a.b.hu/"),
            ("https://b.hu/js/", "https://b.hu/js/a.js"),
            ("https://b.hu/a%20b.js", "https://b.hu/a b.js"),
            ("b.hu:*", "https://b.hu:81/"),
            ("http://b.hu:80", "https://b.hu/"),
        ] {
            assert!(may(source, u), "{source} {u}");
        }
        for (source, u) in [
            ("*", "data:,x"),
            ("*", "blob:https://a.hu/1"),
            ("'self'", "https://b.hu/"),
            ("'self'", "http://a.hu/"),
            ("'none'", "https://a.hu/"),
            ("https:", "http://b.hu/"),
            ("b.hu", "http://b.hu/"),
            ("*.b.hu", "https://b.hu/"),
            ("*.b.hu", "https://ab.hu/"),
            ("b.hu", "https://b.hu:81/"),
            ("https://b.hu/js/a.js", "https://b.hu/js/b.js"),
            ("", "https://b.hu/"),
            ("://", "https://b.hu/"),
            ("ű:ű:/", "https://b.hu/"),
        ] {
            assert!(!may(source, u), "{source} {u}");
        }
    }

    #[test]
    fn texts() {
        let own = url("https://a.hu/");
        let may = |policy: &str| Rules::new(&own, policy, "").allows_text(What::Script, Asker::default(), "alert(1)");
        assert!(may("img-src x") && may("") && may("script-src 'unsafe-inline'"));
        assert!(may("default-src 'sha256-bhHHL3z2vDgxUt0W3dWQOrprscmda2Y5pLsLg4GF+pI='"));
        assert!(!may("default-src *") && !may("script-src 'unsafe-inline' 'nonce-a'") && !may("script-src 'sha256-'"));
        // All of them have to agree.
        assert!(!may("script-src 'unsafe-inline', script-src 'self'"));
    }

    #[test]
    fn reports() {
        let r = Rules::new(&url("https://a.hu/"), "", "script-src 'report-sample'; img-src");
        assert!(r.allows_eval(false, "1+1") && r.allows(What::Image, &url("https://u:p@b.hu/x#y")));
        let all = r.news();
        let told: Vec<_> = all.iter().map(|v| (v.directive, &*v.blocked, &*v.sample, v.harmless)).collect();
        assert_eq!(told, [("script-src", "eval", "1+1", true), ("img-src", "https://b.hu/x", "", true)]);
        assert!(r.news().is_empty());
    }
}
