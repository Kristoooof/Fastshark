//! Cookies. Every cookie belongs to the site in the address bar: what an
//! embedded service sets on one site is invisible to it on all others, so
//! cookies cannot be used to follow the user around.

use crate::time;
use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SameSite {
    None,
    Lax,
    Strict,
}

#[derive(Clone, Debug, PartialEq)]
struct Cookie {
    partition: String,
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    /// `None` ends with the browser session.
    expires: Option<i64>,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    created: i64,
}

/// Where a request comes from, which decides about `SameSite` cookies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin<'a> {
    /// Site in the address bar.
    pub partition: &'a str,
    /// Started by another site than the one it goes to.
    pub cross_site: bool,
    /// The user goes to the address by following a link (not by a form that
    /// changes something).
    pub safe_navigation: bool,
}

pub type Watch = Box<dyn Fn(Option<&str>) + Send + Sync>;

#[derive(Default)]
pub struct Jar {
    cookies: Mutex<Vec<Cookie>>,
    dirty: AtomicBool,
    /// Called when scripts may see something else than before, with the site
    /// that it concerns or `None` for all.
    pub watch: OnceLock<Watch>,
}

const MAX_SIZE: usize = 4096;
const MAX_PER_DOMAIN: usize = 180;
const MAX_TOTAL: usize = 5000;

/// Registrable domain, or the whole host for addresses without one.
pub fn partition(url: &Url) -> String {
    match url.host() {
        Some(url::Host::Domain(d)) => psl::domain_str(d).unwrap_or(d).to_string(),
        Some(h) => h.to_string(),
        None => String::new(),
    }
}

pub fn is_trustworthy(url: &Url) -> bool {
    url.scheme() == "https" || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || host.strip_suffix(domain).is_some_and(|p| p.ends_with('.')) && host.parse::<std::net::IpAddr>().is_err()
}

fn path_matches(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix).is_some_and(|r| r.is_empty() || prefix.ends_with('/') || r.starts_with('/'))
}

fn default_path(url: &Url) -> String {
    let p = url.path();
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].to_string(),
    }
}

/// One `Set-Cookie` header.
fn parse(header: &str, url: &Url, partition: &str) -> Option<Cookie> {
    let mut parts = header.split(';');
    let pair = parts.next()?;
    let (name, value) = pair.split_once('=').unwrap_or(("", pair));
    let (name, value) = (name.trim(), value.trim());
    let control = |s: &str| s.bytes().any(|b| b < 0x20 || b == 0x7F);
    if name.len() + value.len() > MAX_SIZE || name.is_empty() && value.is_empty() || control(name) || control(value) {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let now = time::now();
    let mut c = Cookie {
        partition: partition.to_string(),
        name: name.to_string(),
        value: value.to_string(),
        domain: host.clone(),
        host_only: true,
        path: default_path(url),
        expires: None,
        secure: false,
        http_only: false,
        same_site: SameSite::Lax,
        created: now,
    };
    let mut max_age = None;
    for a in parts {
        let (k, v) = a.split_once('=').unwrap_or((a, ""));
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "expires" => c.expires = c.expires.or(time::parse(v)),
            "max-age" => {
                if let Ok(s) = v.parse::<i64>() {
                    max_age = Some(if s <= 0 { 0 } else { now.saturating_add(s) });
                }
            }
            "domain" => {
                let d = v.trim_start_matches('.').to_ascii_lowercase();
                if d.is_empty() {
                    continue;
                }
                // Nobody may set a cookie for all of `.co.uk`.
                if psl::suffix_str(&d) == Some(&d) && d != host {
                    return None;
                }
                if !domain_matches(&host, &d) {
                    return None;
                }
                c.host_only = psl::suffix_str(&d) == Some(&d);
                c.domain = d;
            }
            "path" if v.starts_with('/') && !control(v) => c.path = v.to_string(),
            "secure" => c.secure = true,
            "httponly" => c.http_only = true,
            "samesite" => {
                c.same_site = match v.to_ascii_lowercase().as_str() {
                    "none" => SameSite::None,
                    "strict" => SameSite::Strict,
                    _ => SameSite::Lax,
                }
            }
            _ => {}
        }
    }
    c.expires = max_age.or(c.expires);
    // 400 days is the longest lifetime browsers accept.
    c.expires = c.expires.map(|e| e.min(now + 400 * 86_400));
    if c.secure && !is_trustworthy(url) || c.same_site == SameSite::None && !c.secure {
        return None;
    }
    let lower = c.name.to_ascii_lowercase();
    if lower.starts_with("__secure-") && !c.secure
        || lower.starts_with("__host-") && !(c.secure && c.host_only && c.path == "/")
    {
        return None;
    }
    Some(c)
}

impl Jar {
    fn lock(&self) -> MutexGuard<'_, Vec<Cookie>> {
        self.cookies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, header: &str, url: &Url, partition: &str) {
        let Some(mut c) = parse(header, url, partition) else { return };
        let mut all = self.lock();
        let same =
            |o: &Cookie| o.partition == c.partition && o.name == c.name && o.domain == c.domain && o.path == c.path;
        let mut seen = !c.http_only;
        if let Some(i) = all.iter().position(same) {
            let old = &all[i];
            seen = !(old.http_only && c.http_only)
                && (&old.value, old.http_only, old.secure, old.expires.is_some())
                    != (&c.value, c.http_only, c.secure, c.expires.is_some())
                || c.expires.is_some_and(|e| e <= time::now());
            // An unencrypted connection must not replace a protected cookie.
            if all[i].secure && !is_trustworthy(url) {
                return;
            }
            c.created = all[i].created;
            all.remove(i);
        }
        let now = time::now();
        all.retain(|c| c.expires.is_none_or(|e| e > now));
        if c.expires.is_none_or(|e| e > now) {
            let neighbours = |o: &Cookie| o.partition == c.partition && o.domain == c.domain;
            if all.iter().filter(|o| neighbours(o)).count() >= MAX_PER_DOMAIN
                && let Some(i) = all.iter().position(neighbours)
            {
                all.remove(i); // the oldest, as the list is in order of arrival
            }
            if all.len() >= MAX_TOTAL {
                all.remove(0);
            }
            all.push(c);
        }
        drop(all);
        self.dirty.store(true, Ordering::Relaxed);
        if seen {
            self.tell(Some(partition));
        }
    }

    fn tell(&self, partition: Option<&str>) {
        if let Some(w) = self.watch.get() {
            w(partition);
        }
    }

    /// Value of the `Cookie` header, if there is anything to send.
    pub fn header(&self, url: &Url, from: Origin) -> Option<String> {
        self.list(url, from, false)
    }

    /// What `document.cookie` shows.
    pub fn for_scripts(&self, url: &Url, partition: &str) -> String {
        let from = Origin { partition, cross_site: false, safe_navigation: false };
        self.list(url, from, true).unwrap_or_default()
    }

    /// Cookies that a script sets, which may not touch those hidden from it.
    pub fn set_by_script(&self, text: &str, url: &Url, partition: &str) {
        let Some(c) = parse(text, url, partition).filter(|c| !c.http_only) else { return };
        let hidden = |o: &Cookie| {
            o.http_only && o.partition == c.partition && o.name == c.name && o.domain == c.domain && o.path == c.path
        };
        if !self.lock().iter().any(hidden) {
            self.set(text, url, partition);
        }
    }

    fn list(&self, url: &Url, from: Origin, for_script: bool) -> Option<String> {
        let host = url.host_str()?.to_ascii_lowercase();
        let (now, trustworthy) = (time::now(), is_trustworthy(url));
        let all = self.lock();
        let mut found: Vec<&Cookie> = all
            .iter()
            .filter(|c| {
                c.partition == from.partition
                    && !(for_script && c.http_only)
                    && (c.domain == host || !c.host_only && domain_matches(&host, &c.domain))
                    && path_matches(url.path(), &c.path)
                    && (trustworthy || !c.secure)
                    && c.expires.is_none_or(|e| e > now)
                    && match c.same_site {
                        _ if !from.cross_site => true,
                        SameSite::None => true,
                        SameSite::Lax => from.safe_navigation,
                        SameSite::Strict => false,
                    }
            })
            .collect();
        found.sort_by_key(|c| (std::cmp::Reverse(c.path.len()), c.created));
        let mut out = String::new();
        for c in found {
            let sep = if out.is_empty() { "" } else { "; " };
            let _ = if c.name.is_empty() {
                write!(out, "{sep}{}", c.value)
            } else {
                write!(out, "{sep}{}={}", c.name, c.value)
            };
        }
        (!out.is_empty()).then_some(out)
    }

    /// Sites with their number of cookies.
    pub fn sites(&self) -> Vec<(String, usize)> {
        let mut out: Vec<(String, usize)> = Vec::new();
        for c in self.lock().iter() {
            match out.iter_mut().find(|(p, _)| *p == c.partition) {
                Some(e) => e.1 += 1,
                None => out.push((c.partition.clone(), 1)),
            }
        }
        out.sort();
        out
    }

    /// Forgets the cookies of one site, or of all.
    pub fn clear(&self, partition: Option<&str>) {
        self.lock().retain(|c| partition.is_some_and(|p| c.partition != p));
        self.dirty.store(true, Ordering::Relaxed);
        self.tell(partition);
    }

    /// Text for the profile, if anything changed since the last call.
    /// Cookies without an expiry date are not kept.
    pub fn to_save(&self) -> Option<String> {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return None;
        }
        let mut out = String::new();
        for c in self.lock().iter() {
            let Some(expires) = c.expires else { continue };
            let flags = [(c.host_only, 'h'), (c.secure, 's'), (c.http_only, 'o')];
            let flags: String = flags.iter().filter(|f| f.0).map(|f| f.1).collect();
            let same_site = match c.same_site {
                SameSite::None => "none",
                SameSite::Lax => "lax",
                SameSite::Strict => "strict",
            };
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}\t{expires}\t{}\t-{flags}\t{same_site}\t{}",
                c.partition, c.domain, c.path, c.name, c.created, c.value
            );
        }
        Some(out)
    }

    pub fn load(&self, text: &str) {
        let now = time::now();
        let one = |l: &str| {
            let f: Vec<&str> = l.splitn(9, '\t').collect();
            let [partition, domain, path, name, expires, created, flags, same_site, value] = f[..] else { return None };
            Some(Cookie {
                partition: partition.into(),
                name: name.into(),
                value: value.into(),
                domain: domain.into(),
                host_only: flags.contains('h'),
                path: path.into(),
                expires: Some(expires.parse().ok().filter(|e| *e > now)?),
                secure: flags.contains('s'),
                http_only: flags.contains('o'),
                same_site: match same_site {
                    "none" => SameSite::None,
                    "strict" => SameSite::Strict,
                    _ => SameSite::Lax,
                },
                created: created.parse().ok()?,
            })
        };
        *self.lock() = text.lines().filter_map(one).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Origin = Origin { partition: "a.com", cross_site: false, safe_navigation: true };

    fn u(s: &str) -> Url {
        Url::parse(s).expect("url")
    }

    fn jar(from: &str, headers: &[&str]) -> Jar {
        let j = Jar::default();
        headers.iter().for_each(|h| j.set(h, &u(from), "a.com"));
        j
    }

    #[test]
    fn basic_rules() {
        let j = jar(
            "https://www.a.com/x/y",
            &["a=1", "b=2; Domain=a.com; Path=/", "c=3; Path=/x/y/z", "d=4; Secure; HttpOnly"],
        );
        assert_eq!(j.header(&u("https://www.a.com/x/q"), HERE).as_deref(), Some("a=1; d=4; b=2"));
        assert_eq!(j.header(&u("https://m.a.com/x/"), HERE).as_deref(), Some("b=2"));
        assert_eq!(j.header(&u("http://www.a.com/x/"), HERE).as_deref(), Some("a=1; b=2"));
        assert_eq!(j.header(&u("https://www.a.com/xy"), HERE).as_deref(), Some("b=2"));
        assert_eq!(j.header(&u("https://nota.com/x"), HERE), None);
        // The same service embedded somewhere else sees nothing.
        assert_eq!(j.header(&u("https://www.a.com/x"), Origin { partition: "b.com", ..HERE }), None);
    }

    #[test]
    fn replacing_and_deleting() {
        let j = jar(
            "https://a.com/",
            &["a=1", "a=2", "b=1", "b=; Max-Age=0", "c=1; Expires=Thu, 01 Jan 1970 00:00:00 GMT"],
        );
        assert_eq!(j.header(&u("https://a.com/"), HERE).as_deref(), Some("a=2"));
    }

    #[test]
    fn refused_cookies() {
        let bad = [
            "a=1; Domain=com",
            "a=1; Domain=b.com",
            "a=1; Domain=x.a.com",
            "a=1; SameSite=None",
            "__Host-a=1; Secure; Path=/; Domain=a.com",
            "__Secure-a=1",
            "=",
            "a=\u{1}",
        ];
        assert_eq!(jar("https://a.com/", &bad).header(&u("https://a.com/"), HERE), None);
        assert_eq!(jar("http://a.com/", &["a=1; Secure"]).header(&u("https://a.com/"), HERE), None);
    }

    #[test]
    fn same_site() {
        let j = jar("https://a.com/", &["s=1; SameSite=Strict", "l=1", "n=1; SameSite=None; Secure"]);
        let get = |cross_site, safe_navigation| {
            j.header(&u("https://a.com/"), Origin { cross_site, safe_navigation, ..HERE })
        };
        assert_eq!(get(false, false).as_deref(), Some("s=1; l=1; n=1"));
        assert_eq!(get(true, true).as_deref(), Some("l=1; n=1"));
        // A foreign form that posts here is not logged in.
        assert_eq!(get(true, false).as_deref(), Some("n=1"));
    }

    #[test]
    fn watching() {
        use std::sync::Arc;
        let (jar, seen) = (Jar::default(), Arc::new(Mutex::new(0)));
        let count = seen.clone();
        let _ = jar.watch.set(Box::new(move |p| {
            assert!(p.is_none_or(|p| p == "a.com"));
            *count.lock().expect("count") += 1;
        }));
        let u = Url::parse("https://a.com/").expect("url");
        // Only what scripts can tell apart counts.
        for (text, changes) in [
            ("a=1", 1),
            ("a=1", 0),
            ("a=2", 1),
            ("h=1; HttpOnly", 0),
            ("h=2; HttpOnly", 0),
            ("a=2; HttpOnly", 1),
            ("a=3; Secure", 1),
            ("a=3; Max-Age=0", 1),
            ("bad=1; Domain=b.com", 0),
        ] {
            let before = *seen.lock().expect("count");
            jar.set(text, &u, "a.com");
            assert_eq!(*seen.lock().expect("count") - before, changes, "{text}");
        }
        jar.clear(None);
        assert_eq!(*seen.lock().expect("count"), 6);
    }

    #[test]
    fn saving() {
        let j = jar("https://a.com/", &["a=x=y; Max-Age=100; Secure; SameSite=Strict", "session=1"]);
        let text = j.to_save().expect("changed");
        assert!(j.to_save().is_none());
        let k = Jar::default();
        k.load(&text);
        k.load(&(text.clone() + "broken line\n"));
        assert_eq!(k.header(&u("https://a.com/"), HERE).as_deref(), Some("a=x=y"));
        assert_eq!(*k.lock(), j.lock()[..1]);
    }
}
