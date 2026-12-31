//! Fetching: HTTP(S), local files and `data:` URLs.

use crate::cache::{Cache, Entry, policy};
use crate::certificate::Certificate;
use crate::cookies::{Jar, Origin, partition};
use crate::downloads::{Download, Downloads, file_name};
use crate::media::file::Piece;
use crate::quick::{Offers, Peer, Quick};
use crate::socket::{Connect, Line, Listener};
use crate::time;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use rustls::DigitallySignedStruct;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::io::Read;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::Poll;
use std::time::{Duration, Instant};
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
    /// It becomes a file, whatever it is.
    pub save: bool,
}

/// Gets the address after redirects, the type and the first bytes.
pub type Peek<'a> = &'a dyn Fn(&Url, &str, &[u8]);

#[derive(Clone, Debug)]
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
    /// What a document says about pages that show it in a frame: the header
    /// `X-Frame-Options`.
    pub framing: String,
    /// `Content-Security-Policy`, and the one that only wants reports.
    pub rules: (String, String),
    /// A document that wants nothing to do with windows of other sites: the
    /// header `Cross-Origin-Opener-Policy`.
    pub apart: bool,
}

/// How a connection is protected.
#[derive(Clone, Debug)]
pub struct Seal {
    pub certificate: Certificate,
    /// 1, 2 or 3.
    pub http: u8,
    /// 12 or 13, if it is known.
    pub tls: Option<u8>,
}

/// Checks servers as the system does it, and remembers with which version of
/// TLS each one has shown its certificate.
#[derive(Debug)]
struct Witness {
    inner: rustls_platform_verifier::Verifier,
    seen: Mutex<std::collections::HashMap<Vec<u8>, u8>>,
}

impl Witness {
    fn new() -> Option<Witness> {
        let provider = rustls::crypto::CryptoProvider::get_default()?.clone();
        Some(Witness { inner: rustls_platform_verifier::Verifier::new(provider).ok()?, seen: Mutex::default() })
    }

    fn version(&self, der: &[u8]) -> Option<u8> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).get(der).copied()
    }

    fn note(&self, der: &[u8], version: u8) {
        let mut all = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= 500 {
            all.clear();
        }
        all.insert(der.to_vec(), version);
    }
}

impl ServerCertVerifier for Witness {
    fn verify_server_cert(
        &self,
        own: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.inner.verify_server_cert(own, others, name, ocsp, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.note(cert, 12);
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.note(cert, 13);
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// The network thread and its connections.
pub(crate) struct Transport {
    pub runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    pub quick: Arc<Quick>,
    witness: Option<Arc<Witness>>,
    upgrades: OnceLock<reqwest::Client>,
}

impl Transport {
    /// Which way a request goes depends on the server.
    fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
        self.runtime.block_on(self.quick.send(&self.client, request))
    }

    /// Which version a server answers with, and how much it sends.
    #[cfg(test)]
    pub fn try_out(&self, url: &Url) -> Result<(reqwest::Version, usize), String> {
        let r = self.send(self.client.get(url.clone()))?;
        let version = r.version();
        let body = self.runtime.block_on(r.bytes()).map_err(|e| explain(&e))?;
        Ok((version, body.len()))
    }

    /// How the connection is protected on which this has come.
    fn seal(&self, answer: &reqwest::Response) -> Option<Seal> {
        let info = answer.extensions().get::<reqwest::tls::TlsInfo>().and_then(|i| i.peer_certificate());
        let peer = answer.extensions().get::<Peer>();
        let der = info.or(peer.map(|p| &p.0[..]))?;
        let tls = if peer.is_some() { Some(13) } else { self.witness.as_ref().and_then(|w| w.version(der)) };
        let http = match answer.version() {
            reqwest::Version::HTTP_3 => 3,
            reqwest::Version::HTTP_2 => 2,
            _ => 1,
        };
        Some(Seal { certificate: Certificate::read(der)?, http, tls })
    }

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
    /// As `Net::fetch`.
    fn fetch(&self, f: &Fetch, sink: &mut Sink) -> Result<(), String>;
    fn cookies(&self, url: &Url) -> String;
    fn set_cookie(&self, text: &str, url: &Url);
    fn connect(&self, c: Connect, on: Listener) -> Box<dyn Line>;
    fn part(&self, url: &Url, page: &Url, from: u64, length: u64) -> Result<Piece, String>;
}

/// Names and passwords that servers ask for by themselves (HTTP Basic). They
/// are forgotten when the browser ends.
#[derive(Default)]
pub struct Logins {
    /// By origin, as they are sent.
    known: Mutex<std::collections::HashMap<String, String>>,
    /// The origins that have asked, with what they said about it.
    asking: Mutex<std::collections::HashMap<String, String>>,
}

/// What a server wants to have a password for. `None` if it asks for something
/// else, or in another way.
fn realm(challenge: &str) -> Option<String> {
    let at = challenge.to_ascii_lowercase().find("basic")?;
    let rest = &challenge[at..];
    let from = rest.to_ascii_lowercase().find("realm=")? + 6;
    let value = rest[from..].trim_start_matches('"');
    Some(value.split(['"', ',']).next().unwrap_or_default().chars().filter(|c| !c.is_control()).take(100).collect())
}

impl Logins {
    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn origin(url: &Url) -> String {
        url.origin().ascii_serialization()
    }

    pub fn set(&self, url: &Url, name: &str, password: &str) {
        let text = format!("Basic {}", encode_base64(format!("{name}:{password}").as_bytes()));
        Logins::lock(&self.known).insert(Logins::origin(url), text);
    }

    /// Whether this server has asked since the last time.
    pub fn take_question(&self, url: &Url) -> Option<String> {
        Logins::lock(&self.asking).remove(&Logins::origin(url))
    }

    fn header(&self, url: &Url) -> String {
        Logins::lock(&self.known).get(&Logins::origin(url)).cloned().unwrap_or_default()
    }
}

#[derive(Default)]
pub struct Net {
    pub logins: Logins,
    pub remote: Option<Arc<dyn Remote>>,
    /// Started by the first request.
    transport: OnceLock<Result<Transport, String>>,
    pub cookies: Jar,
    /// Servers that can do HTTP/3.
    pub offers: Arc<Offers>,
    /// Absent without a profile, as in headless mode.
    pub cache: Option<Cache>,
    pub downloads: Downloads,
    /// Value of `Accept-Language`.
    pub language: Option<String>,
    pub requests: AtomicU64,
    pub bytes: AtomicU64,
    permissions: Mutex<std::collections::HashMap<String, Permission>>,
    /// What the servers of pages have shown, by host and port.
    certificates: Mutex<std::collections::HashMap<(String, u16), Seal>>,
}

/// What arrives for a request of a script, one after the other.
pub enum Flow {
    /// Everything but the body.
    Head(Box<Fetched>),
    Data(Vec<u8>),
}

/// Takes what arrives. It may take its time, which slows the server down, and
/// says whether it wants more.
pub type Sink<'a> = dyn FnMut(Flow) -> bool + 'a;

/// Stops a request from another thread.
#[derive(Clone, Default)]
pub struct Brake(Arc<BrakeState>);

#[derive(Default)]
struct BrakeState {
    pulled: AtomicBool,
    told: tokio::sync::Notify,
    also: Mutex<Vec<Box<dyn Fn() + Send>>>,
}

impl Brake {
    pub fn pull(&self) {
        self.0.pulled.store(true, Ordering::SeqCst);
        self.0.told.notify_one();
        let also = std::mem::take(&mut *self.0.also.lock().unwrap_or_else(PoisonError::into_inner));
        also.iter().for_each(|f| f());
    }

    pub fn is_pulled(&self) -> bool {
        self.0.pulled.load(Ordering::SeqCst)
    }

    /// Does this as well when it is pulled, or now if that has happened.
    pub fn also(&self, f: impl Fn() + Send + 'static) {
        self.0.also.lock().unwrap_or_else(PoisonError::into_inner).push(Box::new(f));
        if self.is_pulled() {
            self.pull();
        }
    }

    /// What comes out of `f`, unless this is pulled before.
    async fn or<T>(&self, f: impl Future<Output = T>) -> Option<T> {
        let stop = async {
            while !self.is_pulled() {
                self.0.told.notified().await;
            }
        };
        let (mut f, mut stop) = (pin!(f), pin!(stop));
        std::future::poll_fn(|cx| match f.as_mut().poll(cx) {
            Poll::Ready(v) => Poll::Ready(Some(v)),
            Poll::Pending => stop.as_mut().poll(cx).map(|()| None),
        })
        .await
    }
}

/// The end of a request that nobody wants any more.
pub const STOPPED: &str = "megszakítva";

/// A body as it arrives.
struct Body {
    response: reqwest::Response,
    brake: Brake,
    handle: tokio::runtime::Handle,
    rest: bytes::Bytes,
}

impl Body {
    /// The next part, `None` at the end.
    fn next(&mut self) -> std::io::Result<Option<bytes::Bytes>> {
        if !self.rest.is_empty() {
            return Ok(Some(std::mem::take(&mut self.rest)));
        }
        let next = self.handle.block_on(self.brake.or(self.response.chunk()));
        match next {
            Some(Ok(b)) => Ok(b),
            Some(Err(e)) => Err(std::io::Error::other(explain(&e))),
            None => Err(std::io::Error::other(STOPPED)),
        }
    }
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.rest.is_empty() {
            match self.next()? {
                Some(b) => self.rest = b,
                None => return Ok(0),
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

/// What a script wants to happen when the answer is somewhere else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Redirect {
    #[default]
    Follow,
    Error,
    /// It only learns that there was one.
    Manual,
}

/// How much a script wants to do with the cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    #[default]
    Default,
    NoStore,
    Reload,
    NoCache,
    ForceCache,
    OnlyIfCached,
}

/// How much of its address a page tells to others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    pub fn parse(s: &str) -> Option<ReferrerPolicy> {
        use ReferrerPolicy as P;
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "no-referrer" => P::NoReferrer,
            "no-referrer-when-downgrade" => P::NoReferrerWhenDowngrade,
            "same-origin" => P::SameOrigin,
            "origin" => P::Origin,
            "strict-origin" => P::StrictOrigin,
            "origin-when-cross-origin" => P::OriginWhenCrossOrigin,
            "strict-origin-when-cross-origin" => P::StrictOriginWhenCrossOrigin,
            "unsafe-url" => P::UnsafeUrl,
            _ => return None,
        })
    }
}

/// The finer wishes of a script.
#[derive(Clone, Debug, Default)]
pub struct Manner {
    pub redirect: Redirect,
    pub cache: CacheMode,
    pub policy: ReferrerPolicy,
    /// Another address of the same origin to name instead of the page.
    pub referrer: Option<Url>,
    pub no_referrer: bool,
    /// Other sites are asked for permission in any case.
    pub asks: bool,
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
    pub manner: Manner,
    pub brake: Brake,
}

pub struct Fetched {
    pub url: Url,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub kind: Answered,
}

/// How much a script may see of an answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Answered {
    #[default]
    Basic,
    /// Another site allows it.
    Cors,
    /// Nothing at all.
    Opaque,
    /// Only that there was a redirect.
    Redirect,
}

/// What another site has allowed for a while.
struct Permission {
    until: Instant,
    methods: Vec<String>,
    headers: Vec<String>,
    with_cookies: bool,
}

impl Permission {
    fn covers(&self, method: &str, names: &[&str]) -> bool {
        let any = |l: &[String]| !self.with_cookies && l.iter().any(|x| x == "*");
        let method_ok = matches!(method, "GET" | "HEAD" | "POST") || any(&self.methods);
        (method_ok || self.methods.iter().any(|m| m == method))
            && names.iter().all(|n| {
                *n != "authorization" && any(&self.headers) || self.headers.iter().any(|h| h.eq_ignore_ascii_case(n))
            })
    }
}

impl Net {
    pub(crate) fn transport(&self) -> Result<&Transport, String> {
        self.transport.get_or_init(|| start(self.offers.clone())).as_ref().map_err(Clone::clone)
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
        self.get_watched(r, None)
    }

    /// Saves something on a page to a file, in the background.
    pub fn save(&self, url: &Url, page: Option<&Url>) -> Result<Arc<Download>, String> {
        // With the cookies that something on that page would get.
        let (kind, own) = (Kind::Image, page.map(partition));
        let r = Request { url, kind, referrer: page, partition: own.as_deref(), post: None, reload: true, save: true };
        match self.http(&r, None) {
            Err(Error::Download(d)) => Ok(d),
            Err(Error::Failed(e)) => Err(e),
            Ok(_) => Err("nem fájl".into()),
        }
    }

    /// The same. `peek` sees the beginning of a document while the rest is still
    /// on its way.
    pub fn get_watched(&self, r: &Request, peek: Option<Peek>) -> Result<Response, Error> {
        if let Some(remote) = self.remote.as_ref().filter(|_| r.url.scheme() != "data") {
            return remote.get(r);
        }
        let answer = match r.url.scheme() {
            "http" | "https" => self.http(r, peek)?,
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

    fn http(&self, r: &Request, peek: Option<Peek>) -> Result<Response, Error> {
        let mut url = r.url.clone();
        url.set_fragment(None);
        let mut post = r.post;
        // Started by another site, or sent on by one along the way.
        let mut cross_site = r.referrer.is_some_and(|f| partition(f) != partition(&url));
        let mut place = r.url.fragment().map(str::to_string);
        for _ in 0..20 {
            let own = partition(&url);
            let site = r.partition.unwrap_or(&own);
            // The store does not know who may show a page in a frame.
            let framed = r.kind == Kind::Document && r.partition.is_some();
            let from = Origin {
                partition: site,
                cross_site: cross_site || site != own,
                safe_navigation: r.kind == Kind::Document && post.is_none() && site == own,
            };
            let cached = self
                .cache
                .as_ref()
                .filter(|_| post.is_none() && !framed && !r.save)
                .and_then(|c| c.get(site, url.as_str()));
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
            // Only the page in the address bar may ask: nobody could tell who a frame is.
            if status == 401
                && r.kind == Kind::Document
                && !framed
                && let Some(why) = realm(&header("www-authenticate"))
            {
                Logins::lock(&self.logins.asking).insert(Logins::origin(&url), why);
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308) && headers.contains_key("location") {
                let mut next = url.join(header("location").trim()).map_err(|e| e.to_string())?;
                if !matches!(next.scheme(), "http" | "https") {
                    return Err(format!("tiltott átirányítás: {}", next.scheme()).into());
                }
                if r.kind != Kind::Document && url.scheme() == "https" {
                    let _ = next.set_scheme("https");
                }
                // The place in the page may come from the redirect.
                if let Some(f) = next.fragment() {
                    place = Some(f.to_string());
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
            if r.save || r.kind == Kind::Document && is_file(&content_type, &header("content-disposition"), status) {
                if framed {
                    return Err("egy keret nem indíthat letöltést".to_string().into());
                }
                let name = file_name(&header("content-disposition"), &url);
                let total = res.content_length();
                // Only what surely is the same file can go on later.
                let (tag, date) = (header("etag"), header("last-modified"));
                let mark = if tag.is_empty() || tag.starts_with("W/") { date } else { tag };
                let can = post.is_none() && total.is_some() && status == 200 && !mark.is_empty();
                let again = (can && header("accept-ranges") != "none").then(|| {
                    let mut more = res.headers().clone();
                    more.clear();
                    let cookies = self.cookies.header(&url, from).unwrap_or_default();
                    let referrer = r.referrer.and_then(|f| referer(f, &url, Default::default())).unwrap_or_default();
                    for (name, value) in [
                        ("user-agent", user_agent_for(&url)),
                        ("cookie", cookies),
                        ("referer", referrer),
                        ("if-range", mark),
                    ] {
                        if let Ok(v) = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| ())
                            && !value.is_empty()
                        {
                            more.insert(HeaderName::from_static(name), v);
                        }
                    }
                    resuming(transport, url.clone(), more)
                });
                let body = Body {
                    response: res,
                    brake: Brake::default(),
                    handle: transport.runtime.handle().clone(),
                    rest: Default::default(),
                };
                return Err(Error::Download(self.downloads.start(url, &name, total, body, again)?));
            }
            let body = Body {
                response: res,
                handle: transport.runtime.handle().clone(),
                brake: Brake::default(),
                rest: Default::default(),
            };
            // Whoever plays it fetches it, piece by piece.
            let is_film = r.kind == Kind::Document && status < 400 && is_film(&content_type);
            let body = match peek.filter(|_| status == 200) {
                _ if is_film => Ok(Vec::new()),
                Some(peek) => read_watched(body, |start| peek(&url, &content_type, start)),
                None => read(body),
            }?;
            let e =
                Entry { fresh_until, etag: header("etag"), last_modified: header("last-modified"), content_type, body };
            let all = |name: &str| {
                let all = headers.get_all(name).iter();
                all.map(|v| String::from_utf8_lossy(v.as_bytes())).collect::<Vec<_>>().join(",")
            };
            let rules = (all("content-security-policy"), all("content-security-policy-report-only"));
            // The store does not know what a document forbids itself.
            let has_rules = r.kind == Kind::Document && rules != Default::default();
            let useful =
                !has_rules && (e.fresh_until > time::now() || !e.etag.is_empty() || !e.last_modified.is_empty());
            if let Some(cache) = &self.cache
                && post.is_none()
                && status == 200
                && p.store
                && useful
                && !is_film
            {
                cache.put(site, url.as_str(), &e);
            }
            let mut out = answer(r, url, status, e);
            out.posted = post.is_some();
            if r.kind == Kind::Document {
                out.url.set_fragment(place.as_deref());
            }
            if r.kind == Kind::Document {
                (out.framing, out.rules) = (header("x-frame-options"), rules);
            }
            let policy = header("cross-origin-opener-policy");
            out.apart = policy.split(';').next().is_some_and(|p| p.trim() == "same-origin");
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
        // Everything that belongs to a page goes by the name its scripts see.
        set(
            "user-agent",
            &user_agent_for(r.referrer.filter(|f| r.kind != Kind::Document && is_choosy(f)).unwrap_or(url)),
        );
        if crate::cookies::is_trustworthy(url) {
            let framed = r.partition.is_some();
            let (dest, mode) = match r.kind {
                Kind::Document if framed => ("iframe", "navigate"),
                Kind::Document => ("document", "navigate"),
                Kind::Style => ("style", "no-cors"),
                Kind::Script => ("script", "no-cors"),
                Kind::Font => ("font", "cors"),
                Kind::Image => ("image", "no-cors"),
            };
            let site = match r.referrer {
                Some(f) => farther(site_of(f, r.url), site_of(f, url)),
                // Nobody has sent the user there.
                None if r.kind == Kind::Document && !framed && !from.cross_site => "none",
                None => "cross-site",
            };
            set("sec-fetch-dest", dest);
            set("sec-fetch-mode", mode);
            set("sec-fetch-site", site);
            if site == "none" {
                set("sec-fetch-user", "?1");
            }
        }
        if r.kind == Kind::Document {
            set("upgrade-insecure-requests", "1");
        }
        if !from.cross_site || from.safe_navigation {
            set("authorization", &self.logins.header(url));
        }
        set("cookie", &self.cookies.header(url, from).unwrap_or_default());
        set("referer", &r.referrer.and_then(|f| referer(f, url, Default::default())).unwrap_or_default());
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
        let answer = t.send(request.headers(headers))?;
        if r.kind == Kind::Document
            && let Some(c) = t.seal(&answer)
            && let Some(at) = server_of(url)
        {
            let mut all = self.certificates.lock().unwrap_or_else(PoisonError::into_inner);
            if all.len() >= 200 {
                all.clear();
            }
            all.insert(at, c);
        }
        Ok(answer)
    }

    /// Who the server of a page is, if it was asked since the start.
    pub fn certificate(&self, page: &Url) -> Option<Seal> {
        self.certificates.lock().unwrap_or_else(PoisonError::into_inner).get(&server_of(page)?).cloned()
    }
}

/// Asks for the rest of a file, as long as it is still the same.
fn resuming(t: &Transport, url: Url, headers: HeaderMap) -> crate::downloads::Again {
    let (client, handle, quick) = (t.client.clone(), t.runtime.handle().clone(), t.quick.clone());
    crate::downloads::Again::new(move |from| {
        let request = client.get(url.clone()).headers(headers.clone()).header("range", format!("bytes={from}-"));
        let response = handle.block_on(quick.send(&client, request))?;
        let range = header_of(response.headers(), "content-range");
        let is_rest = response.status() == 206 && range.starts_with(&format!("bytes {from}-"));
        if !is_rest && response.status() != 200 {
            return Err(format!("a kiszolgáló válasza: {}", response.status()));
        }
        let body = Body { response, brake: Brake::default(), handle: handle.clone(), rest: Default::default() };
        Ok((Box::new(body), is_rest))
    })
}

/// What a server learns about where a request comes from: `Sec-Fetch-Site`.
/// With it, servers refuse what other sites try to do with them.
fn site_of(from: &Url, to: &Url) -> &'static str {
    if from.origin() == to.origin() {
        "same-origin"
    } else if from.scheme() == to.scheme() && crate::cookies::partition(from) == crate::cookies::partition(to) {
        "same-site"
    } else {
        "cross-site"
    }
}

/// After redirects the one counts that is the farthest away.
fn farther(a: &'static str, b: &'static str) -> &'static str {
    let far = |s| ["none", "same-origin", "same-site", "cross-site"].iter().position(|x| *x == s);
    if far(a) > far(b) { a } else { b }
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
fn is_unsafe(b: u8) -> bool {
    b < 0x20 && b != b'\t' || b"\"():<>?@[\\]{}\x7F".contains(&b)
}

/// Whether a page may send this to any site without asking first.
fn is_simple(name: &str, value: &str) -> bool {
    match name {
        _ if value.len() > 128 => false,
        "accept" => !value.bytes().any(is_unsafe),
        "accept-language" | "content-language" => {
            value.bytes().all(|b| b.is_ascii_alphanumeric() || b" *,-.;=".contains(&b))
        }
        "content-type" if !value.bytes().any(is_unsafe) => {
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
    let mut all = h.get_all("access-control-allow-origin").iter();
    let (Some(allowed), None) = (all.next(), all.next()) else { return false };
    let allowed = String::from_utf8_lossy(allowed.as_bytes());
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
        let first = url;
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
                ("user-agent", user_agent_for(page)),
                ("accept", "*/*".to_string()),
                ("range", format!("bytes={from}-{}", from.saturating_add(length - 1))),
                ("accept-encoding", "identity".into()),
                ("accept-language", self.language.clone().unwrap_or_default()),
                ("cookie", self.cookies.header(&url, origin).unwrap_or_default()),
                ("referer", referer(page, &url, Default::default()).unwrap_or_default()),
                ("sec-fetch-dest", "video".into()),
                ("sec-fetch-mode", "no-cors".into()),
                ("sec-fetch-site", farther(site_of(page, first), site_of(page, &url)).into()),
            ];
            for (n, v) in all {
                if !v.is_empty()
                    && let Ok(v) = HeaderValue::from_bytes(v.as_bytes())
                {
                    headers.insert(HeaderName::from_static(n), v);
                }
            }
            let t = self.transport()?;
            let res = t.send(t.client.get(url.clone()).headers(headers))?;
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
                    let body = Body {
                        response: res,
                        brake: Brake::default(),
                        handle: t.runtime.handle().clone(),
                        rest: Default::default(),
                    };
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

    /// The same as `fetch`, all at once.
    pub fn fetch_whole(&self, f: &Fetch) -> Result<Fetched, String> {
        let (mut head, mut body) = (None, Vec::new());
        self.fetch(f, &mut |part| {
            match part {
                Flow::Head(h) => head = Some(h),
                Flow::Data(d) => body.extend_from_slice(&d),
            }
            body.len() as u64 <= MAX_BODY
        })?;
        if body.len() as u64 > MAX_BODY {
            return Err("túl nagy fájl".into());
        }
        let head = head.ok_or("nem jött válasz")?;
        Ok(Fetched { body, ..*head })
    }

    /// Requests of scripts, under the rules for talking to other sites.
    /// An error may also come after a part of the body.
    pub fn fetch(&self, f: &Fetch, sink: &mut Sink) -> Result<(), String> {
        let mut whole = |mut r: Fetched| {
            let body = std::mem::take(&mut r.body);
            if sink(Flow::Head(Box::new(r))) && !body.is_empty() {
                sink(Flow::Data(body));
            }
            Ok(())
        };
        let mut url = f.url.clone();
        url.set_fragment(None);
        if url.scheme() == "data" {
            let r = data(&url).ok_or("hibás data: cím")?;
            return whole(Fetched {
                url,
                redirected: false,
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), r.content_type)],
                body: r.body,
                kind: Answered::Basic,
            });
        }
        if let Some(remote) = &self.remote {
            return remote.fetch(f, sink);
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
        let mut far = "none";
        let mode = f.manner.cache;
        let mut policy_now = f.manner.policy;
        let from = f.manner.referrer.as_ref().filter(|r| r.origin() == f.page.origin()).unwrap_or(f.page);
        let from = (!f.manner.no_referrer).then_some(from);
        for hop in 0..21 {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(format!("tilos: nem támogatott protokoll: {}", url.scheme()));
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
            let simple = matches!(method.as_str(), "GET" | "HEAD" | "POST") && are_simple(&headers);
            if !same && !f.cors && f.manner.redirect != Redirect::Follow {
                return Err("tilos: átirányítás".into());
            }
            if !same && f.cors && hop > 0 && !(url.username().is_empty() && url.password().is_none()) {
                return Err("tilos: név és jelszó a címben".into());
            }
            let named = from.and_then(|p| referer(p, &url, policy_now));
            if !same && (!simple || f.manner.asks) {
                if !f.cors {
                    return Err("tilos: ehhez a másik webhely engedélye kellene".into());
                }
                self.ask_permission(&url, &origin, &method, &headers, with_cookies, f, named.as_deref())?;
            }
            // Answers for other origins carry their permission in headers that the cache does not keep.
            let cache = self.cache.as_ref().filter(|_| same && with_cookies && method == "GET" && headers.is_empty());
            let may_read = !matches!(mode, CacheMode::NoStore | CacheMode::Reload);
            let cached = cache.and_then(|c| c.get(f.partition, url.as_str())).filter(|_| may_read);
            let any = matches!(mode, CacheMode::ForceCache | CacheMode::OnlyIfCached);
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
                kind: Answered::Basic,
            };
            let fresh = |e: &&Entry| any || mode != CacheMode::NoCache && e.fresh_until > time::now();
            if let Some(e) = cached.as_ref().filter(fresh) {
                return whole(from_cache(e.clone(), url));
            }
            if mode == CacheMode::OnlyIfCached {
                return Err("nincs a gyorsítótárban".into());
            }
            // Those of the browser itself are left out if there is nothing to say.
            const OWN: &[&str] =
                &["accept-language", "referer", "origin", "cookie", "if-none-match", "if-modified-since"];
            let mut all = HeaderMap::new();
            let mut set = |name: &str, value: &str| {
                if let (Ok(n), Ok(v)) =
                    (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_bytes(&header_bytes(value)))
                    && (!value.is_empty() || !OWN.contains(&name))
                {
                    all.insert(n, v);
                }
            };
            set("user-agent", &user_agent_for(f.page));
            set("accept", "*/*");
            set("accept-language", self.language.as_deref().unwrap_or_default());
            headers.iter().for_each(|(n, v)| set(n, v));
            set("referer", &named.unwrap_or_default());
            if crate::cookies::is_trustworthy(&url) {
                far = farther(far, site_of(f.page, &url));
                set("sec-fetch-dest", "empty");
                set("sec-fetch-mode", if f.cors { "cors" } else { "no-cors" });
                set("sec-fetch-site", far);
            }
            if !same || !matches!(method.as_str(), "GET" | "HEAD") {
                set("origin", &origin);
            }
            if with_cookies {
                let cross_site = partition(f.page) != partition(&url);
                let from = Origin { partition: f.partition, cross_site, safe_navigation: false };
                if !cross_site && !f.headers.iter().any(|h| h.0.eq_ignore_ascii_case("authorization")) {
                    let login = self.logins.header(&url);
                    if !login.is_empty() {
                        set("authorization", &login);
                    }
                }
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
            } else if matches!(method.as_str(), "POST" | "PUT") {
                request = request.header("content-length", "0");
            }
            let res = t.runtime.block_on(async { f.brake.or(t.quick.send(&t.client, request)).await });
            let res = res.ok_or(STOPPED)??;
            self.requests.fetch_add(1, Ordering::Relaxed);
            let status = res.status();
            let head = res.headers().clone();
            let reason = match res.extensions().get::<hyper::ext::ReasonPhrase>() {
                Some(r) => r.as_bytes().iter().map(|b| char::from(*b)).collect(),
                None => status.canonical_reason().unwrap_or_default().to_string(),
            };
            if with_cookies {
                for c in head.get_all("set-cookie") {
                    self.cookies.set(&String::from_utf8_lossy(c.as_bytes()), &url, f.partition);
                }
            }
            if !same && f.cors && !allows(&head, &origin, with_cookies) {
                return Err("tilos: a másik webhely nem engedi, hogy ez az oldal lássa a válaszát".into());
            }
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) && head.contains_key("location") {
                match f.manner.redirect {
                    Redirect::Follow => {}
                    Redirect::Error => return Err("tilos: átirányítás".into()),
                    Redirect::Manual => {
                        return whole(Fetched {
                            url,
                            redirected: false,
                            status: 0,
                            status_text: String::new(),
                            headers: Vec::new(),
                            body: Vec::new(),
                            kind: Answered::Redirect,
                        });
                    }
                }
                let told = header_of(&head, "referrer-policy");
                if let Some(p) = told.split(',').filter_map(ReferrerPolicy::parse).next_back() {
                    policy_now = p;
                }
                let next = url.join(header_of(&head, "location").trim()).map_err(|e| e.to_string())?;
                if next.origin() != url.origin() {
                    // The next site must not learn secrets meant for this one.
                    headers.retain(|(n, _)| n != "authorization");
                    if !same {
                        origin = "null".into();
                    }
                }
                let to_get = status == 303 && !matches!(method.as_str(), "GET" | "HEAD")
                    || matches!(status.as_u16(), 301 | 302) && method == "POST";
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
                return whole(from_cache(e, url));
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
            let head_only = Fetched {
                url: url.clone(),
                redirected: hop > 0,
                status: if opaque { 0 } else { status.as_u16() },
                status_text: reason,
                headers: head
                    .iter()
                    .filter(|(n, _)| !opaque && visible(n.as_str()))
                    .map(|(n, v)| (n.to_string(), v.as_bytes().iter().map(|b| char::from(*b)).collect()))
                    .collect(),
                body: Vec::new(),
                kind: match () {
                    () if opaque => Answered::Opaque,
                    () if same => Answered::Basic,
                    () => Answered::Cors,
                },
            };
            if !sink(Flow::Head(Box::new(head_only))) {
                return Ok(());
            }
            // A copy for the cache is made on the way.
            let mut copy =
                cache.filter(|_| status == 200 && p.store && mode != CacheMode::NoStore).map(|c| (c, Vec::new()));
            let mut body = Body { response: res, brake: f.brake.clone(), handle, rest: Default::default() };
            while let Some(b) = body.next().map_err(|e| e.to_string())? {
                self.bytes.fetch_add(b.len() as u64, Ordering::Relaxed);
                if let Some((_, all)) = &mut copy {
                    all.extend_from_slice(&b);
                    if all.len() as u64 > MAX_BODY {
                        copy = None;
                    }
                }
                if !opaque && !sink(Flow::Data(b.into())) {
                    return Ok(());
                }
            }
            if let Some((cache, body)) = copy {
                let e = Entry {
                    fresh_until,
                    etag: header_of(&head, "etag"),
                    last_modified: header_of(&head, "last-modified"),
                    content_type: header_of(&head, "content-type"),
                    body,
                };
                if fresh_until > time::now() || !e.etag.is_empty() || !e.last_modified.is_empty() {
                    cache.put(f.partition, url.as_str(), &e);
                }
            }
            return Ok(());
        }
        Err("túl sok átirányítás".into())
    }

    /// Asks another site whether it wants to get such a request at all.
    #[allow(clippy::too_many_arguments)]
    fn ask_permission(
        &self,
        url: &Url,
        origin: &str,
        method: &str,
        headers: &[(String, String)],
        with_cookies: bool,
        f: &Fetch,
        referrer: Option<&str>,
    ) -> Result<(), String> {
        const NO: &str = "tilos: a másik webhely nem engedélyezi ezt a kérést";
        // Many short values together are no longer harmless.
        let large = headers.iter().filter(|(n, v)| is_simple(n, v)).map(|(_, v)| v.len()).sum::<usize>() > 1024;
        let mut names: Vec<&str> =
            headers.iter().filter(|(n, v)| large || !is_simple(n, v)).map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        let partition = f.partition;
        let agent = user_agent_for(f.page);
        let key = format!("{partition}\n{origin}\n{with_cookies}\n{url}");
        {
            let mut all = self.permissions.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            all.retain(|_, p| p.until > now);
            if all.get(&key).is_some_and(|p| p.covers(method, &names)) {
                return Ok(());
            }
        }
        let mut all = HeaderMap::new();
        let list = names.join(",");
        let pairs = [
            ("user-agent", &*agent),
            ("accept", "*/*"),
            ("origin", origin),
            ("referer", referrer.unwrap_or_default()),
            ("access-control-request-method", method),
            ("access-control-request-headers", &list),
        ];
        for (n, v) in pairs {
            if let Ok(v) = HeaderValue::from_str(v)
                && !v.is_empty()
            {
                all.insert(n, v);
            }
        }
        let t = self.transport()?;
        let request = t.client.request(reqwest::Method::OPTIONS, url.clone()).headers(all);
        let res = t.send(request)?;
        let h = res.headers();
        // A list with something odd in it means nothing.
        let list = |name: &str| -> Option<Vec<String>> {
            let all: Vec<String> = h.get_all(name).iter().map(header_text).collect();
            let all = all.join(",");
            let parts = all.split(',').map(str::trim).filter(|p| !p.is_empty());
            parts.map(|p| HeaderName::from_bytes(p.as_bytes()).ok().map(|_| p.to_string())).collect()
        };
        let (methods, allowed) = (list("access-control-allow-methods"), list("access-control-allow-headers"));
        let (Some(methods), Some(allowed)) = (methods, allowed) else { return Err(NO.into()) };
        let seconds = header_of(h, "access-control-max-age").trim().parse().unwrap_or(5).min(7200);
        let until = Instant::now() + Duration::from_secs(seconds);
        let p = Permission { until, methods, headers: allowed, with_cookies };
        if !res.status().is_success() || !allows(h, origin, with_cookies) || !p.covers(method, &names) {
            return Err(NO.into());
        }
        let mut all = self.permissions.lock().unwrap_or_else(PoisonError::into_inner);
        if seconds > 0 && all.len() < 1000 {
            all.insert(key, p);
        }
        Ok(())
    }
}

fn server_of(url: &Url) -> Option<(String, u16)> {
    Some((url.host_str()?.into(), url.port_or_known_default()?))
}

fn header_text(v: &HeaderValue) -> String {
    String::from_utf8_lossy(v.as_bytes()).into_owned()
}

fn are_simple(headers: &[(String, String)]) -> bool {
    headers.iter().all(|(n, v)| is_simple(n, v)) && headers.iter().map(|(_, v)| v.len()).sum::<usize>() <= 1024
}

/// Scripts see every byte of a header as a character.
fn header_bytes(v: &str) -> Vec<u8> {
    v.chars().map(|c| u8::try_from(c).ok()).collect::<Option<_>>().unwrap_or_else(|| v.into())
}

/// Set for sites that give strangers less. The name stays in there, as with
/// all browsers that say which of the known ones they are like.
pub const COMPATIBLE: &str = "FASTSHARK_COMPAT";
const LIKE: &str = "Firefox/140.0";

pub fn user_agent() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let name = || match std::env::var(COMPATIBLE).as_deref() {
        Ok(OTHER) => format!("Mozilla/5.0 ({OS}; rv:{FIREFOX}) Gecko/20100101 Firefox/{FIREFOX}"),
        Ok(_) => like_known(),
        Err(_) => format!("Mozilla/5.0 ({OS}) {OWN}"),
    };
    NAME.get_or_init(name).clone()
}

/// The value of [`COMPATIBLE`] if the user wants to try another name: that of
/// Firefox, without ours. Nothing else about us changes with it.
pub const OTHER: &str = "firefox";
const FIREFOX: &str = "162.0";

fn like_known() -> String {
    format!("Mozilla/5.0 ({OS}; rv:140.0) {OWN} {LIKE}")
}

const OWN: &str = concat!("Fastshark/", env!("CARGO_PKG_VERSION"));
const OS: &str = if cfg!(target_os = "windows") {
    "Windows NT 10.0; Win64; x64"
} else if cfg!(target_os = "macos") {
    "Macintosh; Intel Mac OS X 10_15_7"
} else {
    "X11; Linux x86_64"
};

/// Sites that give browsers they do not know something worse: YouTube old
/// scripts with everything twice, the fonts large files for every width and
/// weight instead of variable ones.
fn is_choosy(url: &Url) -> bool {
    const SITES: [&str; 4] = ["youtube.com", "youtube-nocookie.com", "googlevideo.com", "fonts.googleapis.com"];
    let host = url.host_str().unwrap_or_default();
    SITES.iter().any(|s| host.strip_suffix(s).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
}

/// What a site, and the scripts of its pages, get to see.
pub fn user_agent_for(url: &Url) -> String {
    let own = user_agent();
    if is_choosy(url) && own.ends_with(OWN) { like_known() } else { own }
}

fn start(offers: Arc<Offers>) -> Result<Transport, String> {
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
    let witness = Witness::new().map(Arc::new);
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    // The newest version that both know is taken: TLS 1.3 nearly always.
    let tls = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().ok();
    let tls = tls.zip(witness.clone());
    let tls = tls.map(|(b, w)| b.dangerous().with_custom_certificate_verifier(w).with_no_client_auth());
    let quick = Quick::new(tls.clone(), user_agent(), offers);
    let mut client = reqwest::Client::builder();
    if let Some(mut tls) = tls {
        tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        client = client.tls_backend_preconfigured(tls);
    }
    let client = client
        .user_agent(user_agent())
        // Redirects are followed here, because each step has its own cookies.
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        // As everybody writes them; not all servers take them otherwise.
        .http1_title_case_headers()
        .connect_timeout(Duration::from_secs(15))
        .tls_info(true)
        .read_timeout(Duration::from_secs(45))
        // Some sites send tens of kilobytes about what their page may do.
        .http2_max_header_list_size(256 << 10)
        .http1_max_headers(512)
        .pool_max_idle_per_host(6)
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| explain(&e))?;
    Ok(Transport { runtime, client, quick, witness, upgrades: OnceLock::new() })
}

/// Shows what has arrived each time that it has doubled.
fn read_watched(mut body: Body, peek: impl Fn(&[u8])) -> Result<Vec<u8>, String> {
    let (mut out, mut next) = (Vec::new(), 4 << 10);
    while let Some(b) = body.next().map_err(|e| e.to_string())? {
        out.extend_from_slice(&b);
        if out.len() as u64 > MAX_BODY {
            return Err("túl nagy fájl".into());
        }
        if out.len() >= next && out.len() <= 1 << 20 {
            peek(&out);
            next = out.len() * 2;
        }
    }
    Ok(out)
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
        framing: String::new(),
        rules: Default::default(),
        apart: false,
    }
}

/// What a page tells about where a request comes from.
fn referer(from: &Url, to: &Url, policy: ReferrerPolicy) -> Option<String> {
    use ReferrerPolicy as P;
    if !matches!(from.scheme(), "http" | "https") {
        return None;
    }
    let same = from.origin() == to.origin();
    let downgrade = from.scheme() == "https" && to.scheme() != "https";
    let origin = || Some(from.origin().ascii_serialization() + "/");
    let whole = || {
        let mut f = from.clone();
        f.set_fragment(None);
        let _ = f.set_username("");
        let _ = f.set_password(None);
        if f.as_str().len() > 4096 { origin() } else { Some(f.into()) }
    };
    match policy {
        P::NoReferrer => None,
        P::NoReferrerWhenDowngrade | P::StrictOriginWhenCrossOrigin | P::StrictOrigin if downgrade => None,
        P::Origin | P::StrictOrigin => origin(),
        P::SameOrigin if !same => None,
        P::OriginWhenCrossOrigin | P::StrictOriginWhenCrossOrigin if !same => origin(),
        _ => whole(),
    }
}

/// A film or a sound that can be played here.
pub(crate) fn is_film(content_type: &str) -> bool {
    !crate::script::can_play(content_type).is_empty()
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
        || matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif")
        || is_film(content_type);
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
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let content_type = match ext.as_str() {
        "html" | "htm" | "xhtml" => "text/html",
        "css" => "text/css",
        "png" | "jpg" | "jpeg" | "gif" | "webp" => "image/*",
        "txt" | "md" | "rs" | "toml" | "json" | "js" | "xml" | "log" | "csv" => "text/plain",
        "mp4" | "m4v" => "video/mp4",
        "m4a" => "audio/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "aac" => "audio/aac",
        _ => "application/octet-stream",
    };
    let mut body = Vec::new();
    if !is_film(content_type) {
        f.take(MAX_BODY).read_to_end(&mut body).map_err(|e| e.to_string())?;
    }
    Ok(Response {
        url: url.clone(),
        posted: false,
        status: 200,
        content_type: content_type.into(),
        body,
        fresh_for: Duration::ZERO,
        framing: String::new(),
        rules: Default::default(),
        apart: false,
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
    let content_type = if content_type.is_empty() || content_type.starts_with(';') {
        format!("text/plain{}", if content_type.is_empty() { ";charset=US-ASCII" } else { content_type })
    } else {
        content_type.to_string()
    };
    Some(Response {
        url: url.clone(),
        posted: false,
        status: 200,
        content_type,
        body,
        fresh_for: DEFAULT_FRESH,
        framing: String::new(),
        rules: Default::default(),
        apart: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_choosy_sites_see_a_known_name() {
        let like = |u: &str| user_agent_for(&Url::parse(u).unwrap()).ends_with(LIKE);
        assert!(
            like("https://www.youtube.com/watch") && like("https://youtube.com/") && like("https://a.googlevideo.com/")
        );
        assert!(
            !like("https://notyoutube.com/") && !like("https://youtube.com.example/") && !like("https://example.com/")
        );
        assert!(user_agent_for(&Url::parse("https://youtube.com/").unwrap()).contains(OWN));
    }

    #[test]
    fn logins() {
        assert_eq!(realm("Basic realm=\"router\", charset=\"UTF-8\"").as_deref(), Some("router"));
        assert_eq!(realm("Digest realm=\"x\", basic Realm=y").as_deref(), Some("y"));
        assert_eq!((realm("Digest realm=\"x\""), realm("Basic"), realm("")), (None, None, None));
        let (l, u) = (Logins::default(), Url::parse("http://a.hu/x").expect("url"));
        l.set(&u, "név", "a:b");
        assert_eq!(l.header(&u), "Basic bsOpdjphOmI=");
        assert_eq!(l.header(&Url::parse("http://a.hu:81/x").expect("url")), "");
        assert_eq!(l.header(&Url::parse("https://a.hu/x").expect("url")), "");
        assert_eq!(l.take_question(&u), None);
    }

    #[test]
    fn data_urls() {
        let get = |s: &str| data(&Url::parse(s).expect("url")).map(|r| (r.content_type, r.body));
        assert_eq!(get("data:,a%20b"), Some(("text/plain;charset=US-ASCII".into(), b"a b".to_vec())));
        assert_eq!(get("data:text/css;base64,YXtifQ=="), Some(("text/css".into(), b"a{b}".to_vec())));
        assert_eq!(get("data:x;base64,!"), None);
    }

    #[test]
    fn referrers() {
        let r = |a: &str, b: &str| referer(&Url::parse(a).expect("a"), &Url::parse(b).expect("b"), Default::default());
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
        assert!(!is_file("video/mp4", "", 206) && is_file("video/x-msvideo", "", 200));
        assert!(is_file("audio/mpeg", "attachment", 200));
    }
}
