//! Fetching: HTTP(S), local files and `data:` URLs.

use crate::cache::{Cache, Entry, policy};
use crate::cookies::{Jar, Origin, partition};
use crate::downloads::{Download, Downloads, file_name};
use crate::time;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::runtime::Runtime;
use url::Url;

/// Larger responses are refused instead of filling the memory.
const MAX_BODY: u64 = 64 << 20;

/// How long a response without caching headers may be shared between tabs.
const DEFAULT_FRESH: Duration = Duration::from_secs(300);

/// Why there is nothing to show.
#[derive(Clone, Debug)]
pub enum Error {
    Failed(String),
    /// The answer is a file; it is being saved.
    Download(Arc<Download>),
}

impl From<String> for Error {
    fn from(s: String) -> Error {
        Error::Failed(s)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Failed(s) => f.write_str(s),
            Error::Download(d) => write!(f, "letöltés: {}", d.name()),
        }
    }
}

/// Submitted form data.
#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub content_type: String,
    pub body: Vec<u8>,
}

pub struct Request<'a> {
    pub url: &'a Url,
    pub kind: Kind,
    /// The page that asks. `None` when the user typed the address.
    pub referrer: Option<&'a Url>,
    /// Cookie partition of the page being shown; documents make their own.
    pub partition: Option<&'a str>,
    pub post: Option<&'a Post>,
    /// Ask the server even if the copy at hand still looks fresh.
    pub reload: bool,
}

pub struct Response {
    /// After redirects.
    pub url: Url,
    /// This is the answer to a form, not to a redirect that followed.
    pub posted: bool,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// How long other tabs may use this copy without asking again.
    pub fresh_for: Duration,
}

/// The network thread and its connections.
struct Transport {
    runtime: Runtime,
    client: reqwest::Client,
}

#[derive(Default)]
pub struct Net {
    /// Started by the first request.
    transport: OnceLock<Result<Transport, String>>,
    pub cookies: Jar,
    /// Absent without a profile, as in headless mode.
    pub cache: Option<Cache>,
    pub downloads: Downloads,
    /// Value of `Accept-Language`.
    pub language: Option<String>,
    pub requests: AtomicU64,
    pub bytes: AtomicU64,
}

/// A body as it arrives.
struct Body {
    response: reqwest::Response,
    handle: tokio::runtime::Handle,
    rest: bytes::Bytes,
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.rest.is_empty() {
            match self.handle.block_on(async { self.response.chunk().await }) {
                Ok(Some(b)) => self.rest = b,
                Ok(None) => return Ok(0),
                Err(e) => return Err(std::io::Error::other(explain(&e))),
            }
        }
        let n = out.len().min(self.rest.len());
        out[..n].copy_from_slice(&self.rest.split_to(n));
        Ok(n)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Document,
    Style,
    Image,
    Font,
}

impl Net {
    fn transport(&self) -> Result<&Transport, String> {
        self.transport.get_or_init(start).as_ref().map_err(Clone::clone)
    }

    pub fn get(&self, r: &Request) -> Result<Response, Error> {
        let answer = match r.url.scheme() {
            "http" | "https" => self.http(r)?,
            "file" if r.referrer.is_some_and(|f| f.scheme() != "file") => {
                return Err("webes oldal nem olvashat helyi fájlt".to_string().into());
            }
            "file" => file(r.url)?,
            "data" => data(r.url).ok_or_else(|| "hibás data: cím".to_string())?,
            s => return Err(format!("nem támogatott protokoll: {s}").into()),
        };
        self.requests.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(answer.body.len() as u64, Ordering::Relaxed);
        Ok(answer)
    }

    fn http(&self, r: &Request) -> Result<Response, Error> {
        let mut url = r.url.clone();
        url.set_fragment(None);
        let mut post = r.post;
        // Started by another site, or sent on by one along the way.
        let mut cross_site = r.referrer.is_some_and(|f| partition(f) != partition(&url));
        for _ in 0..20 {
            let own = partition(&url);
            let site = if r.kind == Kind::Document { own.as_str() } else { r.partition.unwrap_or(&own) };
            let from = Origin {
                partition: site,
                cross_site: cross_site || site != own,
                safe_navigation: r.kind == Kind::Document && post.is_none(),
            };
            let cached = self.cache.as_ref().filter(|_| post.is_none()).and_then(|c| c.get(site, url.as_str()));
            if let Some(e) = &cached
                && !r.reload
                && e.fresh_until > time::now()
            {
                return Ok(answer(r, url, 200, cached.unwrap_or_default()));
            }
            let transport = self.transport()?;
            let res = self.send(transport, r, &url, post, from, cached.as_ref())?;
            let status = res.status().as_u16();
            let headers = res.headers().clone();
            let header = |n: &str| {
                headers.get(n).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default()
            };
            for c in headers.get_all("set-cookie") {
                self.cookies.set(&String::from_utf8_lossy(c.as_bytes()), &url, site);
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308) && headers.contains_key("location") {
                let mut next = url.join(header("location").trim()).map_err(|e| e.to_string())?;
                if !matches!(next.scheme(), "http" | "https") {
                    return Err(format!("tiltott átirányítás: {}", next.scheme()).into());
                }
                if r.kind != Kind::Document && url.scheme() == "https" {
                    let _ = next.set_scheme("https");
                }
                next.set_fragment(None);
                if status < 307 {
                    post = None;
                }
                cross_site |= partition(&next) != own;
                url = next;
                continue;
            }
            let p = policy(&header("cache-control"), &header("expires"), &header("vary"), &header("last-modified"));
            let fresh_until = time::now() + p.fresh.unwrap_or(0);
            if let (304, Some(mut e), Some(cache)) = (status, cached, &self.cache) {
                e.fresh_until = fresh_until;
                cache.put(site, url.as_str(), &e);
                return Ok(answer(r, url, 200, e));
            }
            let content_type = header("content-type");
            if r.kind == Kind::Document && is_file(&content_type, &header("content-disposition"), status) {
                let name = file_name(&header("content-disposition"), &url);
                let total = res.content_length();
                let body = Body { response: res, handle: transport.runtime.handle().clone(), rest: Default::default() };
                return Err(Error::Download(self.downloads.start(url, &name, total, body)?));
            }
            let body =
                read(Body { response: res, handle: transport.runtime.handle().clone(), rest: Default::default() })?;
            let e =
                Entry { fresh_until, etag: header("etag"), last_modified: header("last-modified"), content_type, body };
            let useful = e.fresh_until > time::now() || !e.etag.is_empty() || !e.last_modified.is_empty();
            if let Some(cache) = &self.cache
                && post.is_none()
                && status == 200
                && p.store
                && useful
            {
                cache.put(site, url.as_str(), &e);
            }
            let mut out = answer(r, url, status, e);
            out.posted = post.is_some();
            if p.fresh.is_none() {
                out.fresh_for = DEFAULT_FRESH;
            }
            return Ok(out);
        }
        Err("túl sok átirányítás".to_string().into())
    }

    fn send(
        &self,
        t: &Transport,
        r: &Request,
        url: &Url,
        post: Option<&Post>,
        from: Origin,
        cached: Option<&Entry>,
    ) -> Result<reqwest::Response, String> {
        let accept = match r.kind {
            Kind::Document => "text/html,application/xhtml+xml;q=0.9,image/webp,*/*;q=0.8",
            Kind::Style => "text/css,*/*;q=0.1",
            Kind::Font => "font/woff2,font/woff;q=0.9,*/*;q=0.5",
            Kind::Image => "image/webp,image/svg+xml,image/png,image/jpeg,image/gif;q=0.9,*/*;q=0.5",
        };
        let mut headers = HeaderMap::new();
        let mut set = |name: &'static str, value: &str| {
            // A broken value in the cache or a cookie must not block the page.
            if !value.is_empty()
                && let Ok(v) = HeaderValue::from_bytes(value.as_bytes())
            {
                headers.insert(HeaderName::from_static(name), v);
            }
        };
        set("accept", accept);
        set("accept-language", self.language.as_deref().unwrap_or_default());
        set("cookie", &self.cookies.header(url, from).unwrap_or_default());
        set("referer", &r.referrer.and_then(|f| referer(f, url)).unwrap_or_default());
        if let Some(e) = cached {
            set("if-none-match", &e.etag);
            set("if-modified-since", &e.last_modified);
        }
        let mut request = t.client.get(url.clone());
        if let Some(p) = post {
            set("content-type", &p.content_type);
            set("origin", &r.referrer.map_or("null".to_string(), |f| f.origin().ascii_serialization()));
            request = t.client.post(url.clone()).body(p.body.clone());
        } else if r.reload {
            set("cache-control", "max-age=0");
        }
        // Timers are created with the request, so that has to happen inside.
        t.runtime.block_on(async { request.headers(headers).send().await }).map_err(|e| explain(&e))
    }
}

fn start() -> Result<Transport, String> {
    let os = if cfg!(target_os = "windows") {
        "Windows NT 10.0; Win64; x64"
    } else if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else {
        "X11; Linux x86_64"
    };
    // Fails only if one is installed already, which is just as good.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("network")
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let client = reqwest::Client::builder()
        .user_agent(format!("Mozilla/5.0 ({os}) Fastshark/{}", env!("CARGO_PKG_VERSION")))
        // Redirects are followed here, because each step has its own cookies.
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .pool_max_idle_per_host(6)
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| explain(&e))?;
    Ok(Transport { runtime, client })
}

fn read(mut body: Body) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let n = body.by_ref().take(MAX_BODY + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if n as u64 > MAX_BODY { Err("túl nagy fájl".into()) } else { Ok(out) }
}

fn answer(r: &Request, mut url: Url, status: u16, e: Entry) -> Response {
    // The fragment survives redirects.
    if url.fragment().is_none() {
        url.set_fragment(r.url.fragment());
    }
    let fresh = (e.fresh_until - time::now()).clamp(0, 86_400) as u64;
    Response {
        url,
        posted: false,
        status,
        content_type: e.content_type,
        body: e.body,
        fresh_for: Duration::from_secs(fresh),
    }
}

/// The page tells its full address to its own site only, others learn just
/// the origin, and nothing goes from encrypted pages to unencrypted ones.
fn referer(from: &Url, to: &Url) -> Option<String> {
    if !matches!(from.scheme(), "http" | "https") || from.scheme() == "https" && to.scheme() != "https" {
        return None;
    }
    if from.origin() != to.origin() {
        return Some(from.origin().ascii_serialization() + "/");
    }
    let mut f = from.clone();
    f.set_fragment(None);
    let _ = f.set_username("");
    let _ = f.set_password(None);
    Some(f.into())
}

fn is_file(content_type: &str, disposition: &str, status: u16) -> bool {
    let mime = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let shown = mime.is_empty()
        || mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/xhtml+xml" | "application/json" | "application/xml" | "application/javascript"
        )
        || mime.ends_with("+xml")
        || mime.ends_with("+json")
        || matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/gif" | "image/webp");
    let attachment = disposition.trim_start().to_ascii_lowercase().starts_with("attachment");
    status < 400 && (attachment || !shown)
}

/// Common network errors in the user's words.
fn explain(e: &reqwest::Error) -> String {
    // The useful part is in the causes; the first text only repeats the address.
    let mut causes = Vec::new();
    let mut next = std::error::Error::source(e);
    while let Some(c) = next {
        causes.push(c.to_string());
        next = c.source();
    }
    let text = causes.pop().unwrap_or_else(|| e.to_string());
    if e.is_timeout() {
        return format!("A kiszolgáló nem válaszolt időben. ({text})");
    }
    let lower = (causes.join(" ") + &text).to_lowercase();
    let known = [
        ("dns", "Ez a cím nem létezik, vagy nincs internetkapcsolat."),
        ("lookup", "Ez a cím nem létezik, vagy nincs internetkapcsolat."),
        ("certificate", "A webhely tanúsítványa érvénytelen, ezért a kapcsolat nem biztonságos."),
        ("timed out", "A kiszolgáló nem válaszolt időben."),
        ("refused", "A kiszolgáló elutasította a kapcsolatot."),
    ];
    match known.iter().find(|(k, _)| lower.contains(k)) {
        Some((_, hungarian)) => format!("{hungarian} ({text})"),
        None => text,
    }
}

fn file(url: &Url) -> Result<Response, String> {
    let path = url.to_file_path().map_err(|_| "hibás fájlútvonal".to_string())?;
    let f = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!("{}: nem fájl", path.display()));
    }
    let mut body = Vec::new();
    f.take(MAX_BODY).read_to_end(&mut body).map_err(|e| e.to_string())?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let content_type = match ext.as_str() {
        "html" | "htm" | "xhtml" => "text/html",
        "css" => "text/css",
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "image/*",
        "txt" | "md" | "rs" | "toml" | "json" | "js" | "xml" | "log" | "csv" => "text/plain",
        _ => "application/octet-stream",
    };
    Ok(Response {
        url: url.clone(),
        posted: false,
        status: 200,
        content_type: content_type.into(),
        body,
        fresh_for: Duration::ZERO,
    })
}

pub fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: Option<&u8>| c.and_then(|c| (*c as char).to_digit(16));
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (hex(b.get(i + 1)), hex(b.get(i + 2)))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn base64(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for b in s.iter().filter(|b| !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn data(url: &Url) -> Option<Response> {
    let (meta, payload) = url.as_str().strip_prefix("data:")?.split_once(',')?;
    let raw = percent_decode(payload);
    let (content_type, body) = match meta.strip_suffix(";base64") {
        Some(t) => (t, base64(&raw)?),
        None => (meta, raw),
    };
    let content_type = if content_type.is_empty() { "text/plain" } else { content_type }.to_string();
    Some(Response { url: url.clone(), posted: false, status: 200, content_type, body, fresh_for: DEFAULT_FRESH })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls() {
        let get = |s: &str| data(&Url::parse(s).expect("url")).map(|r| (r.content_type, r.body));
        assert_eq!(get("data:,a%20b"), Some(("text/plain".into(), b"a b".to_vec())));
        assert_eq!(get("data:text/css;base64,YXtifQ=="), Some(("text/css".into(), b"a{b}".to_vec())));
        assert_eq!(get("data:x;base64,!"), None);
    }

    #[test]
    fn referrers() {
        let r = |a: &str, b: &str| referer(&Url::parse(a).expect("a"), &Url::parse(b).expect("b"));
        assert_eq!(r("https://u:p@a.com/x?y#z", "https://a.com/").as_deref(), Some("https://a.com/x?y"));
        assert_eq!(r("https://a.com/x", "https://b.com/").as_deref(), Some("https://a.com/"));
        assert_eq!(r("https://a.com/x", "http://a.com/"), None);
        assert_eq!(r("file:///x", "https://a.com/"), None);
    }

    #[test]
    fn files_and_pages() {
        assert!(!is_file("text/html; charset=utf-8", "", 200) && !is_file("image/png", "inline", 200));
        assert!(is_file("application/zip", "", 200) && is_file("text/html", "attachment; filename=a", 200));
        assert!(!is_file("application/octet-stream", "", 404));
    }
}
