//! Fetching: HTTP(S), local files and `data:` URLs.

use crate::cache::{Cache, Entry, policy};
use crate::cookies::{Jar, Origin, partition};
use crate::downloads::{Download, Downloads, file_name};
use crate::media::file::Piece;
use crate::socket::{Connect, Line, Listener};
use crate::time;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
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
pub(crate) struct Transport {
    pub runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    upgrades: OnceLock<reqwest::Client>,
}

impl Transport {
    /// For connections that become something else, which only HTTP/1.1 can do.
    pub fn upgrades(&self) -> &reqwest::Client {
        self.upgrades.get_or_init(|| {
            let b = reqwest::Client::builder()
                .user_agent(user_agent())
                .http1_only()
                .redirect(reqwest::redirect::Policy::none())
                .referer(false)
                .connect_timeout(Duration::from_secs(15))
                .pool_max_idle_per_host(0);
            b.build().unwrap_or_else(|_| self.client.clone())
        })
    }
}

/// Someone else who does the talking. Pages run in processes that cannot
/// reach the network or any file; the browser does it for them.
pub trait Remote: Send + Sync {
    fn get(&self, r: &Request) -> Result<Response, Error>;
    fn fetch(&self, f: &Fetch) -> Result<Fetched, String>;
    fn cookies(&self, url: &Url) -> String;
    fn set_cookie(&self, text: &str, url: &Url);
    fn connect(&self, c: Connect, on: Listener) -> Box<dyn Line>;
    fn part(&self, url: &Url, page: &Url, from: u64, length: u64) -> Result<Piece, String>;
}

#[derive(Default)]
pub struct Net {
    pub remote: Option<Arc<dyn Remote>>,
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
    Script,
}

/// When cookies go along with a request of a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credentials {
    Omit,
    SameOrigin,
    Include,
}

/// A request made by a script.
pub struct Fetch<'a> {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub credentials: Credentials,
    /// Without it, the script may send to other sites but not see the answer.
    pub cors: bool,
    /// The page of the script.
    pub page: &'a Url,
    pub partition: &'a str,
    pub reload: bool,
}

pub struct Fetched {
    pub url: Url,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The script must not see anything of the answer.
    pub opaque: bool,
}

impl Net {
    pub(crate) fn transport(&self) -> Result<&Transport, String> {
        self.transport.get_or_init(start).as_ref().map_err(Clone::clone)
    }

    /// What `document.cookie` shows.
    pub fn cookies_for_scripts(&self, url: &Url, partition: &str) -> String {
        match &self.remote {
            Some(r) => r.cookies(url),
            None => self.cookies.for_scripts(url, partition),
        }
    }

    pub fn set_cookie_by_script(&self, text: &str, url: &Url, partition: &str) {
        match &self.remote {
            Some(r) => r.set_cookie(text, url),
            None => self.cookies.set_by_script(text, url, partition),
        }
    }

    pub fn get(&self, r: &Request) -> Result<Response, Error> {
        if let Some(remote) = self.remote.as_ref().filter(|_| r.url.scheme() != "data") {
            return remote.get(r);
        }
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
            Kind::Script => "*/*",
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

/// Headers a script may not set, because servers rely on them.
fn is_forbidden(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "accept-charset",
        "accept-encoding",
        "access-control-request-headers",
        "access-control-request-method",
        "connection",
        "content-length",
        "cookie",
        "cookie2",
        "date",
        "dnt",
        "expect",
        "host",
        "keep-alive",
        "origin",
        "referer",
        "set-cookie",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "via",
    ];
    NAMES.contains(&name) || name.starts_with("proxy-") || name.starts_with("sec-")
}

/// Headers that need no permission from another site.
fn is_simple(name: &str, value: &str) -> bool {
    match name {
        "accept" | "accept-language" | "content-language" => value.len() <= 128,
        "content-type" => {
            let mime = value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
            matches!(mime.as_str(), "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain")
        }
        _ => false,
    }
}

pub(crate) fn header_of(h: &HeaderMap, name: &str) -> String {
    h.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default()
}

/// Whether the other site lets the page see its answer.
fn allows(h: &HeaderMap, origin: &str, with_cookies: bool) -> bool {
    let allowed = header_of(h, "access-control-allow-origin");
    let allowed = allowed.trim();
    if with_cookies {
        return allowed == origin && header_of(h, "access-control-allow-credentials").trim() == "true";
    }
    allowed == "*" || allowed == origin
}

/// Total length from `bytes 0-9/100`.
fn total(range: &str) -> Option<u64> {
    range.rsplit_once('/')?.1.trim().parse().ok()
}

impl Net {
    /// Part of a film or a piece of music for a page.
    pub fn part(&self, url: &Url, page: &Url, partition: &str, from: u64, length: u64) -> Result<Piece, String> {
        if let Some(r) = &self.remote {
            return r.part(url, page, from, length);
        }
        let length = length.clamp(1, 16 << 20);
        let mut url = url.clone();
        url.set_fragment(None);
        if url.scheme() == "file" {
            if page.scheme() != "file" {
                return Err("webes oldal nem olvashat helyi fájlt".into());
            }
            let path = url.to_file_path().map_err(|()| "hibás cím")?;
            let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
            let total = f.metadata().map_err(|e| e.to_string())?.len();
            std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(from)).map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            f.take(length).read_to_end(&mut out).map_err(|e| e.to_string())?;
            return Ok(Piece { bytes: out.into(), whole: false, total: Some(total) });
        }
        for _ in 0..10 {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(format!("nem támogatott protokoll: {}", url.scheme()));
            }
            if page.scheme() == "https" && url.scheme() == "http" {
                url.set_scheme("https").map_err(|()| "titkosítatlan cím")?;
            }
            let cross_site = crate::cookies::partition(&url) != partition;
            let origin = Origin { partition, cross_site, safe_navigation: false };
            let mut headers = HeaderMap::new();
            let all = [
                ("accept", "*/*".to_string()),
                ("range", format!("bytes={from}-{}", from.saturating_add(length - 1))),
                ("accept-encoding", "identity".into()),
                ("accept-language", self.language.clone().unwrap_or_default()),
                ("cookie", self.cookies.header(&url, origin).unwrap_or_default()),
                ("referer", referer(page, &url).unwrap_or_default()),
            ];
            for (n, v) in all {
                if !v.is_empty()
                    && let Ok(v) = HeaderValue::from_bytes(v.as_bytes())
                {
                    headers.insert(HeaderName::from_static(n), v);
                }
            }
            let t = self.transport()?;
            let request = t.client.get(url.clone()).headers(headers);
            let res = t.runtime.block_on(async { request.send().await }).map_err(|e| explain(&e))?;
            let status = res.status().as_u16();
            let head = res.headers().clone();
            for c in head.get_all("set-cookie") {
                self.cookies.set(&String::from_utf8_lossy(c.as_bytes()), &url, partition);
            }
            self.requests.fetch_add(1, Ordering::Relaxed);
            match status {
                301 | 302 | 303 | 307 | 308 if head.contains_key("location") => {
                    url = url.join(header_of(&head, "location").trim()).map_err(|e| e.to_string())?;
                }
                // Past the end.
                416 => {
                    let total = total(&header_of(&head, "content-range"));
                    return Ok(Piece { bytes: Default::default(), whole: false, total });
                }
                200 | 206 => {
                    let body = Body { response: res, handle: t.runtime.handle().clone(), rest: Default::default() };
                    let bytes = read(body)?;
                    self.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    let total = total(&header_of(&head, "content-range"));
                    return Ok(Piece { bytes: bytes.into(), whole: status == 200, total });
                }
                s => return Err(format!("a kiszolgáló válasza: {s}")),
            }
        }
        Err("túl sok átirányítás".into())
    }

    /// Requests of scripts, under the rules for talking to other sites.
    pub fn fetch(&self, f: &Fetch) -> Result<Fetched, String> {
        let mut url = f.url.clone();
        url.set_fragment(None);
        if url.scheme() == "data" {
            let r = data(&url).ok_or("hibás data: cím")?;
            return Ok(Fetched {
                url,
                redirected: false,
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), r.content_type)],
                body: r.body,
                opaque: false,
            });
        }
        if let Some(remote) = &self.remote {
            return remote.fetch(f);
        }
        let mut origin = f.page.origin().ascii_serialization();
        let (mut method, mut body) = (f.method.clone(), f.body.clone());
        let mut headers: Vec<(String, String)> = f
            .headers
            .iter()
            .map(|(n, v)| (n.to_ascii_lowercase(), v.clone()))
            .filter(|(n, _)| !is_forbidden(n))
            .collect();
        // Once another site was involved, the answers of the own one need a permission too.
        let mut left = false;
        for hop in 0..20 {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(format!("nem támogatott protokoll: {}", url.scheme()));
            }
            if f.page.scheme() == "https" && url.scheme() == "http" {
                url.set_scheme("https").map_err(|()| "titkosítatlan cím")?;
            }
            let same = url.origin() == f.page.origin() && !left;
            left |= !same;
            let with_cookies = match f.credentials {
                Credentials::Omit => false,
                Credentials::SameOrigin => same,
                Credentials::Include => true,
            };
            let simple =
                matches!(method.as_str(), "GET" | "HEAD" | "POST") && headers.iter().all(|(n, v)| is_simple(n, v));
            if !same && !simple {
                if !f.cors {
                    return Err("ehhez a másik webhely engedélye kellene".into());
                }
                self.ask_permission(&url, &origin, &method, &headers, with_cookies)?;
            }
            // Answers for other origins carry their permission in headers that the cache does not keep.
            let cache = self.cache.as_ref().filter(|_| same && with_cookies && method == "GET" && headers.is_empty());
            let cached = cache.and_then(|c| c.get(f.partition, url.as_str())).filter(|_| !f.reload);
            let from_cache = |e: Entry, url: Url| Fetched {
                url,
                redirected: hop > 0,
                status: 200,
                status_text: "OK".into(),
                headers: vec![
                    ("content-type".into(), e.content_type),
                    ("etag".into(), e.etag),
                    ("last-modified".into(), e.last_modified),
                ],
                body: e.body,
                opaque: false,
            };
            if let Some(e) = cached.as_ref().filter(|e| e.fresh_until > time::now()) {
                return Ok(from_cache(e.clone(), url));
            }
            let mut all = HeaderMap::new();
            let mut set = |name: &str, value: &str| {
                if let (Ok(n), Ok(v)) =
                    (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_bytes(value.as_bytes()))
                    && !value.is_empty()
                {
                    all.insert(n, v);
                }
            };
            set("accept", "*/*");
            set("accept-language", self.language.as_deref().unwrap_or_default());
            headers.iter().for_each(|(n, v)| set(n, v));
            set("referer", &referer(f.page, &url).unwrap_or_default());
            if !same || !matches!(method.as_str(), "GET" | "HEAD") {
                set("origin", &origin);
            }
            if with_cookies {
                let cross_site = partition(f.page) != partition(&url);
                let from = Origin { partition: f.partition, cross_site, safe_navigation: false };
                set("cookie", &self.cookies.header(&url, from).unwrap_or_default());
            }
            if let Some(e) = &cached {
                set("if-none-match", &e.etag);
                set("if-modified-since", &e.last_modified);
            }
            let t = self.transport()?;
            let verb = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| "hibás metódus")?;
            let mut request = t.client.request(verb, url.clone()).headers(all);
            if let Some(b) = &body {
                request = request.body(b.clone());
            }
            let res = t.runtime.block_on(async { request.send().await }).map_err(|e| explain(&e))?;
            self.requests.fetch_add(1, Ordering::Relaxed);
            let status = res.status();
            let head = res.headers().clone();
            if with_cookies {
                for c in head.get_all("set-cookie") {
                    self.cookies.set(&String::from_utf8_lossy(c.as_bytes()), &url, f.partition);
                }
            }
            if !same && f.cors && !allows(&head, &origin, with_cookies) {
                return Err("a másik webhely nem engedi, hogy ez az oldal lássa a válaszát".into());
            }
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) && head.contains_key("location") {
                let next = url.join(header_of(&head, "location").trim()).map_err(|e| e.to_string())?;
                if next.origin() != url.origin() {
                    // The next site must not learn secrets meant for this one.
                    headers.retain(|(n, _)| n != "authorization");
                    if !same {
                        origin = "null".into();
                    }
                }
                let to_get =
                    status == 303 && method != "HEAD" || matches!(status.as_u16(), 301 | 302) && method == "POST";
                if to_get {
                    (method, body) = ("GET".into(), None);
                    headers.retain(|(n, _)| !n.starts_with("content-"));
                }
                url = next;
                continue;
            }
            let handle = t.runtime.handle().clone();
            let p = policy(
                &header_of(&head, "cache-control"),
                &header_of(&head, "expires"),
                &header_of(&head, "vary"),
                &header_of(&head, "last-modified"),
            );
            let fresh_until = time::now() + p.fresh.unwrap_or(0);
            if let (304, Some(mut e), Some(cache)) = (status.as_u16(), cached, cache) {
                e.fresh_until = fresh_until;
                cache.put(f.partition, url.as_str(), &e);
                return Ok(from_cache(e, url));
            }
            let body = read(Body { response: res, handle, rest: Default::default() })?;
            self.bytes.fetch_add(body.len() as u64, Ordering::Relaxed);
            if let Some(cache) = cache
                && status == 200
                && p.store
            {
                let e = Entry {
                    fresh_until,
                    etag: header_of(&head, "etag"),
                    last_modified: header_of(&head, "last-modified"),
                    content_type: header_of(&head, "content-type"),
                    body: body.clone(),
                };
                if fresh_until > time::now() || !e.etag.is_empty() || !e.last_modified.is_empty() {
                    cache.put(f.partition, url.as_str(), &e);
                }
            }
            let exposed = header_of(&head, "access-control-expose-headers").to_ascii_lowercase();
            let exposed: Vec<&str> = exposed.split(',').map(str::trim).collect();
            let visible = |n: &str| {
                let basic = ["cache-control", "content-language", "content-length", "content-type", "expires"];
                let basic = basic.contains(&n) || matches!(n, "last-modified" | "pragma");
                !n.starts_with("set-cookie")
                    && (same || basic || exposed.contains(&n) || !with_cookies && exposed.contains(&"*"))
            };
            let opaque = !same && !f.cors;
            return Ok(Fetched {
                url,
                redirected: hop > 0,
                status: if opaque { 0 } else { status.as_u16() },
                status_text: status.canonical_reason().unwrap_or_default().into(),
                headers: head
                    .iter()
                    .filter(|(n, _)| !opaque && visible(n.as_str()))
                    .map(|(n, v)| (n.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
                    .collect(),
                body: if opaque { Vec::new() } else { body },
                opaque,
            });
        }
        Err("túl sok átirányítás".into())
    }

    /// Asks another site whether it wants to get such a request at all.
    fn ask_permission(
        &self,
        url: &Url,
        origin: &str,
        method: &str,
        headers: &[(String, String)],
        with_cookies: bool,
    ) -> Result<(), String> {
        let mut names: Vec<&str> = headers.iter().filter(|(n, v)| !is_simple(n, v)).map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        let mut all = HeaderMap::new();
        let list = names.join(",");
        let pairs =
            [("origin", origin), ("access-control-request-method", method), ("access-control-request-headers", &list)];
        for (n, v) in pairs {
            if let Ok(v) = HeaderValue::from_str(v)
                && !v.is_empty()
            {
                all.insert(n, v);
            }
        }
        let t = self.transport()?;
        let request = t.client.request(reqwest::Method::OPTIONS, url.clone()).headers(all);
        let res = t.runtime.block_on(async { request.send().await }).map_err(|e| explain(&e))?;
        let h = res.headers();
        let lists = |name: &str, what: &str| {
            let v = header_of(h, name).to_ascii_lowercase();
            v.split(',').map(str::trim).any(|x| x == what.to_ascii_lowercase() || x == "*" && !with_cookies)
        };
        let ok = res.status().is_success()
            && allows(h, origin, with_cookies)
            && (matches!(method, "GET" | "HEAD" | "POST") || lists("access-control-allow-methods", method))
            && names.iter().all(|n| lists("access-control-allow-headers", n));
        if ok { Ok(()) } else { Err("a másik webhely nem engedélyezi ezt a kérést".into()) }
    }
}

pub fn user_agent() -> String {
    let os = if cfg!(target_os = "windows") {
        "Windows NT 10.0; Win64; x64"
    } else if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else {
        "X11; Linux x86_64"
    };
    format!("Mozilla/5.0 ({os}) Fastshark/{}", env!("CARGO_PKG_VERSION"))
}

fn start() -> Result<Transport, String> {
    // Fails only if one is installed already, which is just as good.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    // The first random number costs some 50 ms, for which the first connection
    // should not have to wait.
    let warm = || {
        let _ = aws_lc_rs::rand::fill(&mut [0; 8]);
    };
    let _ = std::thread::Builder::new().name("noise".into()).spawn(warm);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("network")
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let client = reqwest::Client::builder()
        .user_agent(user_agent())
        // Redirects are followed here, because each step has its own cookies.
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .pool_max_idle_per_host(6)
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| explain(&e))?;
    Ok(Transport { runtime, client, upgrades: OnceLock::new() })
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
pub(crate) fn explain(e: &reqwest::Error) -> String {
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

pub fn encode_base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let at = |i: usize| u32::from(c.get(i).copied().unwrap_or(0));
        let v = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            out.push(if i > c.len() { '=' } else { DIGITS[(v >> (18 - 6 * i) & 63) as usize] as char });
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
