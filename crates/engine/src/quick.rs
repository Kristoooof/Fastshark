//! HTTP/3: requests in packets of their own (QUIC) instead of a TCP
//! connection. A server is asked like this once it has said that it can
//! (`Alt-Svc`), and only when a connection stands: until then, and whenever it
//! does not work, everything goes the usual way.

use crate::fast::HashMap;
use crate::transport::Way;
use bytes::{Buf, Bytes};
use h3::client::SendRequest;
use h3_quinn::OpenStreams;
use hyper_util::client::proxy::matcher::Matcher;
use reqwest::ResponseBuilderExt;
use reqwest::header::{self, HeaderMap, HeaderName, HeaderValue};
use rustls::pki_types::CertificateDer;
use std::io::Write;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

/// A server is its host and its port.
type Key = (String, u16);

/// So long a request waits for a connection to a server that is known to work.
const PATIENCE: Duration = Duration::from_millis(300);
const CONNECTING: Duration = Duration::from_secs(5);
/// The other address of a server gets its turn after this.
const NEXT_ADDRESS: Duration = Duration::from_millis(150);
/// Nothing more comes for so long: the answer is lost.
const SILENCE: Duration = Duration::from_secs(45);
/// Without requests a connection is closed after this.
const IDLE: Duration = Duration::from_secs(45);
/// No statement of a server counts for longer.
const LONGEST: Duration = Duration::from_secs(30 * 24 * 3600);
const MAX_HEADERS: u64 = 256 << 10;
const MAX_KNOWN: usize = 2000;

struct Known {
    until: SystemTime,
    /// A connection has worked.
    proven: bool,
    /// It has not worked lately.
    rests: Option<Instant>,
    failures: u32,
}

#[derive(Clone)]
struct Line {
    send: SendRequest<OpenStreams, Bytes>,
    connection: quinn::Connection,
    /// Everybody who uses it has a copy.
    busy: Arc<Mutex<Instant>>,
}

enum State {
    Opening(watch::Receiver<Option<Line>>),
    Open(Line),
}

/// Why there is no answer, and whether the server may have seen the request.
struct Trouble {
    seen: bool,
    why: String,
}

/// For an answer: who the server is.
#[derive(Clone)]
pub struct Peer(pub Vec<u8>);

/// Which servers can do it. That is kept until the next start, so that already
/// the first page comes like this.
#[derive(Default)]
pub struct Offers {
    all: Mutex<HashMap<Key, Known>>,
    changed: AtomicBool,
}

impl Offers {
    /// One server in each line: host, port, and until when it counts.
    pub fn load(&self, text: &str) {
        let mut all = lock(&self.all);
        for line in text.lines().take(MAX_KNOWN) {
            let mut words = line.split(' ');
            let (Some(host), Some(port), Some(until)) = (words.next(), words.next(), words.next()) else { continue };
            let (Ok(port), Ok(until)) = (port.parse(), until.parse::<u32>()) else { continue };
            let until = UNIX_EPOCH + Duration::from_secs(until.into());
            all.insert((host.to_string(), port), Known { until, proven: true, rests: None, failures: 0 });
        }
    }

    /// Those that have worked, if something is different now.
    pub fn to_save(&self) -> Option<String> {
        if !self.changed.swap(false, Ordering::Relaxed) {
            return None;
        }
        let (all, now) = (lock(&self.all), SystemTime::now());
        let good = all.iter().filter(|(_, k)| k.proven && k.until > now);
        let seconds = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut lines: Vec<String> = good.map(|((h, p), k)| format!("{h} {p} {}\n", seconds(k.until))).collect();
        lines.sort_unstable();
        Some(lines.concat())
    }

    pub fn clear(&self) {
        lock(&self.all).clear();
        self.changed.store(true, Ordering::Relaxed);
    }
}

/// So many servers in a row that did not answer: the network lets nothing
/// through.
const BLOCKED: u32 = 3;

pub struct Quick {
    known: Arc<Offers>,
    /// How many servers have failed in a row, and when the last one did.
    silent: Mutex<(u32, Instant)>,
    lines: Mutex<HashMap<Key, State>>,
    /// Nothing if there is no network like that.
    endpoint: tokio::sync::OnceCell<Option<quinn::Endpoint>>,
    tls: Option<Arc<rustls::ClientConfig>>,
    proxies: Matcher,
    agent: String,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Quick {
    /// `tls` is what other connections use as well.
    pub fn new(tls: Option<rustls::ClientConfig>, agent: String, known: Arc<Offers>) -> Arc<Quick> {
        let tls = tls.filter(|_| std::env::var_os("FASTSHARK_HTTP3").is_none_or(|v| v != "0")).map(|mut c| {
            c.alpn_protocols = vec![b"h3".to_vec()];
            Arc::new(c)
        });
        Arc::new(Quick {
            known,
            silent: Mutex::new((0, Instant::now())),
            lines: Mutex::default(),
            endpoint: Default::default(),
            tls,
            proxies: Matcher::from_system(),
            agent,
        })
    }

    /// Sends a request whichever way is the best one now.
    pub async fn send(
        self: &Arc<Self>,
        client: &reqwest::Client,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, String> {
        let request = request.build().map_err(|e| crate::net::explain(&e))?;
        let key = self.key(&request);
        if let Some(key) = &key
            && let Some(line) = self.line(key).await
        {
            match self.ask(line, &request).await {
                Ok(answer) => {
                    self.worked(key);
                    self.learn(key, answer.headers());
                    return Ok(answer);
                }
                Err(t) => {
                    self.failed(key);
                    // What may have done something must not be done twice.
                    if t.seen && !request.method().is_safe() {
                        return Err(t.why);
                    }
                }
            }
        }
        let answer = client.execute(request).await.map_err(|e| crate::net::explain(&e))?;
        if let Some(key) = &key {
            self.learn(key, answer.headers());
        }
        Ok(answer)
    }

    /// The server, if this request could go to it like that.
    fn key(&self, r: &reqwest::Request) -> Option<Key> {
        let url = r.url();
        let has_body = r.body().is_none_or(|b| b.as_bytes().is_some());
        if self.tls.is_none() || url.scheme() != "https" || !has_body {
            return None;
        }
        // Whoever wants everything to go through a proxy gets that.
        if self.proxies.intercept(&url.as_str().parse().ok()?).is_some() {
            return None;
        }
        Some((url.host_str()?.trim_matches(['[', ']']).to_string(), url.port_or_known_default()?))
    }

    /// Remembers what a server says about itself.
    fn learn(self: &Arc<Self>, key: &Key, headers: &HeaderMap) {
        let Some(said) = headers.get("alt-svc").and_then(|v| v.to_str().ok()) else { return };
        let mut all = lock(&self.known.all);
        let Some(long) = offered(said, key) else {
            if all.remove(key).is_some_and(|k| k.proven) {
                self.known.changed.store(true, Ordering::Relaxed);
            }
            return;
        };
        let until = SystemTime::now() + long.min(LONGEST);
        if let Some(k) = all.get_mut(key) {
            k.until = until;
            return;
        }
        if all.len() >= MAX_KNOWN {
            all.clear();
        }
        all.insert(key.clone(), Known { until, proven: false, rests: None, failures: 0 });
        drop(all);
        // The next request will need it.
        self.begin(key);
    }

    fn worked(&self, key: &Key) {
        lock(&self.silent).0 = 0;
        if let Some(k) = lock(&self.known.all).get_mut(key) {
            if !k.proven {
                self.known.changed.store(true, Ordering::Relaxed);
            }
            (k.proven, k.failures, k.rests) = (true, 0, None);
        }
    }

    fn failed(&self, key: &Key) {
        lock(&self.lines).remove(key);
        if let Some(k) = lock(&self.known.all).get_mut(key) {
            k.failures += 1;
            // One connection may end at any time; if it goes on like that there
            // is something in the way.
            if k.failures >= 2 || !k.proven {
                if std::mem::replace(&mut k.proven, false) {
                    self.known.changed.store(true, Ordering::Relaxed);
                }
                k.rests = Some(Instant::now() + Duration::from_secs(60 << (2 * k.failures.min(3))));
            }
        }
    }

    /// A connection to this server, unless that would take long.
    async fn line(self: &Arc<Self>, key: &Key) -> Option<Line> {
        let mut opening = self.begin(key)?;
        let is_proven = lock(&self.known.all).get(key).is_some_and(|k| k.proven);
        if !is_proven {
            return opening.borrow().clone();
        }
        let stands = timeout(PATIENCE, opening.wait_for(Option::is_some)).await.ok()?.ok()?;
        stands.clone()
    }

    /// Opens a connection if there is none. The answer has it when it stands,
    /// and ends if it fails.
    fn begin(self: &Arc<Self>, key: &Key) -> Option<watch::Receiver<Option<Line>>> {
        let mut lines = lock(&self.lines);
        match lines.get(key) {
            Some(State::Open(l)) if l.connection.close_reason().is_none() => {
                return Some(watch::channel(Some(l.clone())).1);
            }
            Some(State::Opening(r)) => return Some(r.clone()),
            _ => {}
        }
        lines.remove(key);
        let now = Instant::now();
        let silent = *lock(&self.silent);
        if silent.0 >= BLOCKED && silent.1.elapsed() < Duration::from_secs(300) {
            return None;
        }
        let may = |k: &Known| k.until > SystemTime::now() && k.rests.is_none_or(|t| t <= now);
        if !lock(&self.known.all).get(key).is_some_and(may) {
            return None;
        }
        let (tell, wait) = watch::channel(None);
        lines.insert(key.clone(), State::Opening(wait.clone()));
        let (this, key) = (self.clone(), key.clone());
        tokio::spawn(async move {
            let line = timeout(CONNECTING, this.open(&key)).await.ok().flatten();
            match line {
                Some(l) => {
                    lock(&this.lines).insert(key.clone(), State::Open(l.clone()));
                    this.worked(&key);
                    tell.send_replace(Some(l.clone()));
                    drop(tell);
                    this.look_after(&key, l).await;
                }
                None => {
                    let mut s = lock(&this.silent);
                    *s = (s.0 + 1, Instant::now());
                    drop(s);
                    this.failed(&key);
                }
            }
        });
        Some(wait)
    }

    /// Closes a connection that nobody needs any more.
    async fn look_after(&self, key: &Key, l: Line) {
        let (connection, busy) = (l.connection.clone(), l.busy.clone());
        drop(l);
        loop {
            tokio::select! {
                _ = connection.closed() => break,
                () = tokio::time::sleep(IDLE / 3) => {}
            }
            // This one, and the one that waits for requests.
            if Arc::strong_count(&busy) <= 2 && lock(&busy).elapsed() > IDLE {
                break;
            }
        }
        let mut lines = lock(&self.lines);
        if matches!(lines.get(key), Some(State::Open(l)) if l.connection.stable_id() == connection.stable_id()) {
            lines.remove(key);
        }
    }

    async fn endpoint(&self) -> Option<quinn::Endpoint> {
        let make = || async {
            let mut transport = quinn::TransportConfig::default();
            transport
                .max_idle_timeout(Some(quinn::VarInt::from_u32(30_000).into()))
                // Something that is waited for for long must not look dead.
                .keep_alive_interval(Some(Duration::from_secs(12)))
                .initial_rtt(Duration::from_millis(100))
                .stream_receive_window(quinn::VarInt::from_u32(6 << 20))
                .receive_window(quinn::VarInt::from_u32(15 << 20))
                .max_concurrent_bidi_streams(quinn::VarInt::from_u32(0));
            let tls = quinn::crypto::rustls::QuicClientConfig::try_from(self.tls.clone()?).ok()?;
            let mut config = quinn::ClientConfig::new(Arc::new(tls));
            config.transport_config(Arc::new(transport));
            // The first one takes both kinds of addresses.
            let places = [SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)), SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))];
            let mut endpoint = places.into_iter().find_map(|p| quinn::Endpoint::client(p).ok())?;
            endpoint.set_default_client_config(config);
            Some(endpoint)
        };
        self.endpoint.get_or_init(make).await.clone()
    }

    /// The first address that answers.
    async fn reach(&self, (host, port): &Key, config: Option<quinn::ClientConfig>) -> Option<quinn::Connection> {
        let endpoint = self.endpoint().await?;
        let only_v4 = endpoint.local_addr().is_ok_and(|a| a.is_ipv4());
        let all = tokio::net::lookup_host((host.as_str(), *port)).await.ok()?;
        let all: Vec<SocketAddr> = all.filter(|a| a.is_ipv4() || !only_v4).collect();
        // The first of each kind; one of both kinds often does not work.
        let first = *all.first()?;
        let second = all.iter().copied().find(|a| a.is_ipv4() != first.is_ipv4());
        let one = |to: SocketAddr, after: Duration| {
            let (endpoint, config) = (endpoint.clone(), config.clone());
            async move {
                tokio::time::sleep(after).await;
                let c = match config {
                    Some(c) => endpoint.connect_with(c, to, host),
                    None => endpoint.connect(to, host),
                };
                c.ok()?.await.ok()
            }
        };
        let (a, b) = (one(first, Duration::ZERO), async {
            match second {
                Some(s) => one(s, NEXT_ADDRESS).await,
                None => None,
            }
        });
        tokio::pin!(a, b);
        tokio::select! {
            c = &mut a => match c { Some(c) => Some(c), None => (&mut b).await },
            c = &mut b => match c { Some(c) => Some(c), None => (&mut a).await },
        }
    }

    async fn open(&self, key: &Key) -> Option<Line> {
        let connection = self.reach(key, None).await?;
        let (mut driver, send) = h3::client::builder()
            .max_field_section_size(MAX_HEADERS)
            .build(h3_quinn::Connection::new(connection.clone()))
            .await
            .ok()?;
        tokio::spawn(async move { driver.wait_idle().await });
        Some(Line { send, connection, busy: Arc::new(Mutex::new(Instant::now())) })
    }

    /// A connection for a single page, without help from requests before it.
    pub async fn own_line(&self, url: &url::Url, way: &Way) -> Result<quinn::Connection, String> {
        let tls = self.tls.clone().ok_or("a HTTP/3 ki van kapcsolva")?;
        if self.proxies.intercept(&url.as_str().parse().map_err(|_| "hibás cím")?).is_some() {
            return Err("proxyn keresztül nem megy".into());
        }
        let tls = if way.hashes.is_empty() {
            tls
        } else {
            Arc::new(crate::transport::only_these(way.hashes.clone()).ok_or("nincs titkosítás")?)
        };
        let tls = quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(|e| e.to_string())?;
        let mut config = quinn::ClientConfig::new(Arc::new(tls));
        config.transport_config(Arc::new(crate::transport::transport()));
        let host = url.host_str().ok_or("hibás cím")?.trim_matches(['[', ']']).to_string();
        let port = url.port_or_known_default().ok_or("hibás cím")?;
        self.reach(&(host, port), Some(config)).await.ok_or_else(|| "nem érhető el".into())
    }

    async fn ask(&self, mut line: Line, r: &reqwest::Request) -> Result<reqwest::Response, Trouble> {
        let early = |why: String| Trouble { seen: false, why };
        let late = |why: String| Trouble { seen: true, why };
        *lock(&line.busy) = Instant::now();
        let mut url = r.url().clone();
        url.set_fragment(None);
        let mut request = http::Request::new(());
        *request.method_mut() = r.method().clone();
        *request.version_mut() = http::Version::HTTP_3;
        *request.uri_mut() = url.as_str().parse().map_err(|_| early("hibás cím".into()))?;
        let headers = request.headers_mut();
        headers.insert(header::ACCEPT, HeaderValue::from_static("*/*"));
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, br"));
        if let Ok(v) = HeaderValue::from_str(&self.agent) {
            headers.insert(header::USER_AGENT, v);
        }
        let of_connection = ["host", "connection", "keep-alive", "proxy-connection", "transfer-encoding", "upgrade"];
        for name in r.headers().keys().filter(|n| !of_connection.contains(&n.as_str())) {
            headers.remove(name);
            for v in r.headers().get_all(name) {
                headers.append(name, v.clone());
            }
        }
        let body = r.body().and_then(|b| b.as_bytes()).map(Bytes::copy_from_slice).filter(|b| !b.is_empty());
        if let Some(b) = &body {
            headers.insert(header::CONTENT_LENGTH, b.len().into());
        }
        let mut stream = line.send.send_request(request).await.map_err(|e| early(e.to_string()))?;
        if let Some(b) = body {
            // A server that knows enough does not take the rest.
            let _ = stream.send_data(b).await;
        }
        let _ = stream.finish().await;
        let head = loop {
            let head = timeout(SILENCE, stream.recv_response()).await.map_err(|_| late("nincs válasz".into()))?;
            let head = head.map_err(|e| late(e.to_string()))?;
            // More of them may come before the real one.
            if !head.status().is_informational() {
                break head;
            }
        };
        let peer = line.connection.peer_identity().and_then(|p| p.downcast::<Vec<CertificateDer<'static>>>().ok());
        let (parts, ()) = head.into_parts();
        let length = parts.headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        let length = length.filter(|_| r.method() != http::Method::HEAD && !matches!(parts.status.as_u16(), 204 | 304));
        let unpack = Unpack::new(&parts.headers);
        let mut answer = http::Response::builder().status(parts.status).version(http::Version::HTTP_3).url(url);
        if let Some(p) = peer.as_ref().and_then(|p| p.first()) {
            answer = answer.extension(Peer(p.to_vec()));
        }
        let is_packed = !matches!(unpack, Unpack::Not);
        for (n, v) in &parts.headers {
            // As with other ways, the page gets what was in it.
            let about_packing = |n: &HeaderName| *n == header::CONTENT_ENCODING || *n == header::CONTENT_LENGTH;
            if !(is_packed && about_packing(n)) {
                answer = answer.header(n, v);
            }
        }
        let (tx, rx) = mpsc::channel(4);
        tokio::spawn(pump(stream, line, unpack, length, tx));
        let rest = Rest { rx, left: length.filter(|_| !is_packed) };
        answer.body(reqwest::Body::wrap(rest)).map(Into::into).map_err(|e| late(e.to_string()))
    }
}

type Part = Result<Bytes, String>;

/// Takes the body from the line as fast as somebody reads it.
async fn pump(
    mut stream: h3::client::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>,
    line: Line,
    mut unpack: Unpack,
    length: Option<u64>,
    to: mpsc::Sender<Part>,
) {
    let (mut count, mut empty) = (0, 0);
    let end = loop {
        let part = tokio::select! {
            () = to.closed() => return,
            p = timeout(SILENCE, stream.recv_data()) => p,
        };
        let out = match part {
            Err(_) => break Err("a kiszolgáló elhallgatott".to_string()),
            Ok(Err(e)) => break Err(e.to_string()),
            // `h3` 0.0.9 also says that when a piece without content comes.
            Ok(Ok(None)) if empty < 4 && length != Some(count) => {
                empty += 1;
                Ok(Bytes::new())
            }
            Ok(Ok(None)) if length.is_some_and(|l| l != count) => break Err("a válasz vége hiányzik".into()),
            Ok(Ok(None)) => break unpack.finish(),
            Ok(Ok(Some(mut b))) => {
                let b = b.copy_to_bytes(b.remaining());
                (count, empty) = (count + b.len() as u64, 0);
                unpack.more(b)
            }
        };
        let out = match out {
            Ok(b) => b,
            Err(e) => break Err(e),
        };
        if !out.is_empty() && to.send(Ok(out)).await.is_err() {
            return;
        }
    };
    *lock(&line.busy) = Instant::now();
    if !matches!(&end, Ok(b) if b.is_empty()) {
        let _ = to.send(end).await;
    }
}

enum Unpack {
    Not,
    Gzip(Box<flate2::write::MultiGzDecoder<Vec<u8>>>),
    Brotli(Box<brotli::DecompressorWriter<Vec<u8>>>),
}

impl Unpack {
    fn new(headers: &HeaderMap) -> Unpack {
        match headers.get(header::CONTENT_ENCODING).map(HeaderValue::as_bytes) {
            Some(b"gzip" | b"x-gzip") => Unpack::Gzip(Box::new(flate2::write::MultiGzDecoder::new(Vec::new()))),
            Some(b"br") => Unpack::Brotli(Box::new(brotli::DecompressorWriter::new(Vec::new(), 16 << 10))),
            _ => Unpack::Not,
        }
    }

    fn more(&mut self, b: Bytes) -> Part {
        let wrong = |e: std::io::Error| format!("hibás tömörítés: {e}");
        match self {
            Unpack::Not => Ok(b),
            Unpack::Gzip(d) => {
                d.write_all(&b).and_then(|()| d.flush()).map_err(wrong)?;
                Ok(std::mem::take(d.get_mut()).into())
            }
            Unpack::Brotli(d) => {
                d.write_all(&b).and_then(|()| d.flush()).map_err(wrong)?;
                Ok(std::mem::take(d.get_mut()).into())
            }
        }
    }

    fn finish(&mut self) -> Part {
        let wrong = |e: std::io::Error| format!("hibás tömörítés: {e}");
        match self {
            Unpack::Not => Ok(Bytes::new()),
            Unpack::Gzip(d) => {
                d.try_finish().map_err(wrong)?;
                Ok(std::mem::take(d.get_mut()).into())
            }
            Unpack::Brotli(d) => {
                d.close().map_err(wrong)?;
                Ok(std::mem::take(d.get_mut()).into())
            }
        }
    }
}

/// The body of an answer, as far as it has come.
struct Rest {
    rx: mpsc::Receiver<Part>,
    left: Option<u64>,
}

impl http_body::Body for Rest {
    type Data = Bytes;
    type Error = String;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, String>>> {
        self.rx.poll_recv(cx).map(|p| {
            p.map(|p| {
                p.map(|b| {
                    self.left = self.left.map(|l| l.saturating_sub(b.len() as u64));
                    http_body::Frame::data(b)
                })
            })
        })
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.left.map_or_else(Default::default, http_body::SizeHint::with_exact)
    }
}

/// For how long a server offers HTTP/3 at the same place, according to its
/// `Alt-Svc`. Other places do not count: they could be made up for each visitor.
fn offered(said: &str, (host, port): &Key) -> Option<Duration> {
    said.split(',').find_map(|one| {
        let mut parts = one.split(';').map(str::trim);
        let place = parts.next()?.strip_prefix("h3=")?.trim_matches('"');
        let (h, p) = place.rsplit_once(':')?;
        if !(h.is_empty() || h.eq_ignore_ascii_case(host)) || p.parse() != Ok(*port) {
            return None;
        }
        let seconds = parts.find_map(|p| p.strip_prefix("ma=")).and_then(|s| s.trim_matches('"').parse().ok());
        Some(Duration::from_secs(seconds.unwrap_or(24 * 3600))).filter(|d| !d.is_zero())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::certificate::Certificate;
    use std::sync::atomic::AtomicUsize;

    /// A server on this computer, and what a client needs to believe it.
    fn server(count: Arc<AtomicUsize>) -> (Key, rustls::ClientConfig, quinn::Endpoint) {
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("a certificate");
        let der = made.cert.der().clone();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        let provider = || Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let b = rustls::ServerConfig::builder_with_provider(provider()).with_safe_default_protocol_versions();
        let mut tls =
            b.expect("versions").with_no_client_auth().with_single_cert(vec![der.clone()], key.into()).expect("");
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let tls = quinn::crypto::rustls::QuicServerConfig::try_from(tls).expect("for packets");
        let config = quinn::ServerConfig::with_crypto(Arc::new(tls));
        let e = quinn::Endpoint::server(config, SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("a socket");
        let (port, own) = (e.local_addr().expect("a place").port(), e.clone());
        tokio::spawn(async move {
            while let Some(c) = e.accept().await {
                count.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(serve(c));
            }
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der).expect("a root");
        let b = rustls::ClientConfig::builder_with_provider(provider()).with_safe_default_protocol_versions();
        let client = b.expect("versions").with_root_certificates(roots).with_no_client_auth();
        (("localhost".into(), port), client, own)
    }

    fn packed(kind: &str, data: &[u8]) -> Vec<u8> {
        if kind == "br" {
            let mut w = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 20);
            w.write_all(data).expect("packed");
            return w.into_inner();
        }
        let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        w.write_all(data).expect("packed");
        w.finish().expect("packed")
    }

    async fn serve(c: quinn::Incoming) {
        let Ok(c) = c.await else { return };
        let own = c.clone();
        let mut h: h3::server::Connection<_, Bytes> =
            h3::server::Connection::new(h3_quinn::Connection::new(c)).await.expect("a connection");
        while let Ok(Some(r)) = h.accept().await {
            let own = own.clone();
            tokio::spawn(async move {
                let Ok((request, mut s)) = r.resolve_request().await else { return };
                let mut body = Vec::new();
                while let Ok(Some(mut b)) = s.recv_data().await {
                    body.extend_from_slice(&b.copy_to_bytes(b.remaining()));
                }
                let text = "sok szöveg ".repeat(50_000);
                let answer = http::Response::builder().header("alt-svc", "h3=\":1\"; ma=5");
                let path = request.uri().path().to_string();
                let (answer, data) = match path.as_str() {
                    "/gzip" | "/br" => {
                        let data = packed(&path[1..], text.as_bytes());
                        let answer = answer.header("content-encoding", &path[1..]);
                        (answer.header("content-length", data.len()), data)
                    }
                    "/kurz" => (answer.header("content-length", 100), b"kevesebb".to_vec()),
                    "/rossz" => (answer.header("content-encoding", "gzip"), b"nem gzip".to_vec()),
                    "/vege" => return own.close(7u32.into(), b""),
                    "/nagy" => (answer.header("content-length", 9_000_000), vec![7; 9_000_000]),
                    "/vissza" => {
                        let agent = request.headers().get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("-");
                        let head = format!("{} {agent} ", request.method());
                        (answer.header("x-uj", "1").header("x-uj", "2"), [head.as_bytes(), &body].concat())
                    }
                    _ => (answer.status(404), Vec::new()),
                };
                let _ = s.send_response(answer.body(()).expect("an answer")).await;
                // Some servers send pieces without content in between.
                let mut data = Bytes::from(data);
                let first = data.split_to(data.len() / 2);
                for d in [first, Bytes::new(), Bytes::new(), data] {
                    let _ = s.send_data(d).await;
                }
                let _ = s.finish().await;
            });
        }
    }

    #[test]
    fn there_and_back() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("");
        runtime.block_on(async {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
            let count = Arc::new(AtomicUsize::new(0));
            let (key, tls, server) = server(count.clone());
            let kept = Arc::new(Offers::default());
            let mut q = Quick::new(Some(tls), "teszt".into(), kept.clone());
            Arc::get_mut(&mut q).expect("only here").proxies = Matcher::builder().build();
            let client = reqwest::Client::builder().no_proxy().build().expect("a client");
            let url = |p: &str| format!("https://localhost:{}{p}", key.1);
            let get = async |p: &str| {
                let r = q.send(&client, client.get(url(p))).await?;
                let (status, version) = (r.status().as_u16(), r.version());
                assert_eq!(version, http::Version::HTTP_3);
                r.bytes().await.map(|b| (status, b)).map_err(|e| e.to_string())
            };
            // Nobody has said that it can do that, and there is nothing else.
            assert!(get("/gzip").await.is_err() && count.load(Ordering::Relaxed) == 0);
            let mut said = HeaderMap::new();
            said.insert("alt-svc", HeaderValue::from_str(&format!("h3=\":{}\"; ma=60", key.1)).expect("a header"));
            let ready = async || {
                q.learn(&key, &said);
                for _ in 0..100 {
                    if matches!(lock(&q.lines).get(&key), Some(State::Open(_))) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            ready().await;
            let text = "sok szöveg ".repeat(50_000);
            for p in ["/gzip", "/br"] {
                let (status, b) = get(p).await.expect("an answer");
                assert_eq!((status, &b[..]), (200, text.as_bytes()), "{p}");
                q.learn(&key, &said); // the server takes it back each time
            }
            let post = client.post(url("/vissza")).header("x-a", "b").body("küldött");
            let r = q.send(&client, post).await.expect("an answer");
            assert_eq!(r.headers().get_all("x-uj").iter().count(), 2);
            assert!(Certificate::read(&r.extensions().get::<Peer>().expect("a certificate").0).is_some());
            assert_eq!(r.text().await.expect("a text"), "POST teszt küldött");
            let all = futures(&get, 20).await;
            assert!(all.into_iter().all(|r| r.expect("an answer").1.len() == 9_000_000));
            assert!(get("/kurz").await.is_err() && get("/rossz").await.is_err());
            assert_eq!(get("/nincs").await.expect("an answer").0, 404);
            // Half of it is enough.
            let mut r = q.send(&client, client.get(url("/nagy"))).await.expect("an answer");
            assert!(r.chunk().await.expect("a part").is_some());
            drop(r);
            assert_eq!(count.load(Ordering::Relaxed), 1);
            // It ends in the middle: the next one gets a new connection.
            assert!(q.send(&client, client.get(url("/vege"))).await.is_err());
            ready().await;
            assert_eq!(get("/vissza").await.expect("an answer").1, "GET teszt ");
            assert_eq!(count.load(Ordering::Relaxed), 2);
            // Nobody there any more: that must not take long, and then rest.
            server.close(0u32.into(), b"");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(get("/vissza").await.is_err());
            // It is remembered, and nonsense is not.
            q.learn(&key, &said);
            q.worked(&key);
            let text = kept.to_save().expect("something new");
            assert!(text.starts_with(&format!("localhost {} ", key.1)) && kept.to_save().is_none());
            let again = Offers::default();
            again.load(&(text.clone() + "\n\nx\nx y z\nx 1\nx 99999 1\nx 1 99999999999999999999\n"));
            again.changed.store(true, Ordering::Relaxed);
            assert_eq!(again.to_save(), Some(text));
        });
    }

    async fn futures<T>(get: &impl AsyncFn(&str) -> T, n: usize) -> Vec<T> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(get("/nagy").await);
        }
        out
    }

    /// Needs the real network: `cargo test real_servers -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the real network"]
    fn real_servers() {
        let net = crate::net::Net::default();
        let mut good = 0;
        for host in ["www.google.com", "www.youtube.com", "cloudflare-quic.com", "www.reddit.com"] {
            let mut ways = Vec::new();
            for _ in 0..3 {
                let url = url::Url::parse(&format!("https://{host}/")).expect("an address");
                let start = Instant::now();
                let r = net.transport().and_then(|t| t.try_out(&url));
                ways.push(r.map(|(v, n)| format!("{v:?} {n} byte {} ms", start.elapsed().as_millis())));
                std::thread::sleep(Duration::from_millis(1500));
            }
            good += u32::from(ways.iter().any(|w| w.as_ref().is_ok_and(|w| w.starts_with("HTTP/3"))));
            println!("{host}: {ways:?}");
        }
        assert!(good >= 2, "{good}");
    }

    #[test]
    fn offers() {
        let key = ("a.hu".to_string(), 443);
        let long = |s| offered(s, &key).map(|d| d.as_secs());
        assert_eq!(long("h3=\":443\"; ma=2592000,h3-29=\":443\"; ma=2592000"), Some(2_592_000));
        assert_eq!(long("h3-29=\":443\", h3=\"a.hu:443\""), Some(86_400));
        for no in [
            "clear",
            "",
            "h3=\":8443\"",
            "h3=\"b.hu:443\"",
            "h3=\":443\"; ma=0",
            "h2=\":443\"",
            "h3=",
            "h3=\"",
            "h3=\":99999999\"",
            ";;,,=\":",
        ] {
            assert_eq!(long(no), None, "{no}");
        }
    }
}
