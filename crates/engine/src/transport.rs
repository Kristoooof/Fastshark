//! WebTransport: many streams and single packets between a page and a server,
//! over one HTTP/3 connection of its own.

use crate::certificate::Certificate;
use crate::net::Net;
use crate::quick::Quick;
use crate::socket::{Action, Connect, Event, Line, Listener};
use crate::time::days;
use aws_lc_rs::digest;
use bytes::{Buf, BufMut};
use h3::qpack::{self, HeaderField};
use quinn::{Connection, ReadError, RecvStream, SendStream, VarInt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::timeout;

/// What the page wants besides the address.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Way {
    /// SHA-256 of certificates that count although nobody has signed them.
    pub hashes: Vec<Vec<u8>>,
}

/// Streams have numbers: even ones were opened by the page, odd ones by the
/// server.
#[derive(Clone, Debug, PartialEq)]
pub enum Deed {
    /// `both` if the server can answer on it.
    Open {
        stream: u64,
        both: bool,
        order: i32,
    },
    Order(u64, i32),
    Write {
        stream: u64,
        data: Vec<u8>,
        last: bool,
    },
    /// The page has room for some more of it.
    Want(u64),
    Reset(u64, u32),
    Stop(u64, u32),
    Packet(Vec<u8>),
    /// Asks for a secret that only both sides of this connection know.
    Export {
        number: u64,
        label: Vec<u8>,
        context: Vec<u8>,
        length: u32,
    },
    Close(u32, String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum News {
    /// The longest packet, the chosen protocol, and all that the server said.
    Ready(u32, String, Vec<(String, String)>),
    Opened(u64),
    Came(u64, bool),
    Wrote(u64),
    Data {
        stream: u64,
        data: Vec<u8>,
        last: bool,
    },
    /// The server does not go on writing.
    Reset(u64, u32),
    /// The server does not go on reading.
    Stopped(u64, u32),
    Packet(Vec<u8>),
    Exported(u64, Vec<u8>),
    Draining,
    Closed(u32, String),
}

const CONNECTING: Duration = Duration::from_secs(15);
const GOODBYE: Duration = Duration::from_secs(2);
/// Streams of one kind that a server may have open.
const MAX_STREAMS: u32 = 100;
/// All streams of a connection.
const MAX_OPEN: usize = 4096;
/// What waits to be sent.
const MAX_WAITING: usize = 64 << 20;
/// Packets are lost anyway if too many wait to be read.
const MAX_UNREAD: usize = 4 << 20;
const PIECE: usize = 64 << 10;
const MAX_HEADERS: usize = 64 << 10;
/// The longest farewell.
const MAX_REASON: usize = 1024;

mod wire {
    pub const CONTROL: u64 = 0;
    pub const TO_DECODER: u64 = 2;
    pub const TO_ENCODER: u64 = 3;
    /// How streams of the page begin.
    pub const ONE_WAY: u64 = 0x54;
    pub const BOTH_WAYS: u64 = 0x41;

    pub const DATA: u64 = 0;
    pub const HEADERS: u64 = 1;
    pub const SETTINGS: u64 = 4;
    pub const GOAWAY: u64 = 7;

    pub const EXTENDED_CONNECT: u64 = 0x8;
    pub const DATAGRAMS: u64 = 0x33;
    /// Different drafts have different names for the same thing.
    pub const ENABLED: [u64; 4] = [0x2B60_3742, 0xC671_706A, 0x2C7C_F000, 0x14E9_CD29];

    pub const CLOSE: u64 = 0x2843;
    pub const DRAIN: u64 = 0x78AE;

    pub const NO_ERROR: u32 = 0x100;
    pub const GONE: u32 = 0x170D_7B68;
    pub const REJECTED: u32 = 0x3994_BD84;
}

/// The numbers of the page have a range of their own in HTTP/3.
const FIRST_CODE: u64 = 0x52E4_A40F_A8DB;

fn to_wire(code: u32) -> VarInt {
    let n = u64::from(code);
    VarInt::from_u64(FIRST_CODE + n + n / 0x1E).unwrap_or(VarInt::MAX)
}

fn from_wire(code: VarInt) -> u32 {
    let Some(n) = code.into_inner().checked_sub(FIRST_CODE) else { return 0 };
    u32::try_from(n - n / 0x1F).unwrap_or(0)
}

fn number(out: &mut Vec<u8>, n: u64) {
    match n {
        0..=0x3F => out.put_u8(n as u8),
        0x40..=0x3FFF => out.put_u16(n as u16 | 0x4000),
        0x4000..=0x3FFF_FFFF => out.put_u32(n as u32 | 0x8000_0000),
        _ => out.put_u64(n | 0xC000_0000_0000_0000),
    }
}

fn take_number(from: &mut impl Buf) -> Option<u64> {
    if !from.has_remaining() {
        return None;
    }
    let length = 1usize << (from.chunk().first()? >> 6);
    if from.remaining() < length {
        return None;
    }
    let first = u64::from(from.get_u8() & 0x3F);
    Some((1..length).fold(first, |n, _| n << 8 | u64::from(from.get_u8())))
}

async fn read_number(from: &mut RecvStream) -> Option<u64> {
    let mut b = [0u8; 8];
    from.read_exact(&mut b[..1]).await.ok()?;
    let length = 1usize << (b[0] >> 6);
    from.read_exact(&mut b[1..length]).await.ok()?;
    take_number(&mut &b[..length])
}

fn frame(kind: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 16);
    number(&mut out, kind);
    number(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

/// Skips what is of no use here.
async fn skip(from: &mut RecvStream, mut length: u64) -> Option<()> {
    while length > 0 {
        let c = from.read_chunk(length.min(PIECE as u64) as usize, true).await.ok()??;
        length -= c.bytes.len() as u64;
    }
    Some(())
}

async fn read_body(from: &mut RecvStream, length: u64, most: usize) -> Option<Vec<u8>> {
    if length > most as u64 {
        return None;
    }
    let mut body = Vec::new();
    while (body.len() as u64) < length {
        let c = from.read_chunk(length as usize - body.len(), true).await.ok()??;
        body.extend_from_slice(&c.bytes);
    }
    Some(body)
}

struct Session {
    orders: UnboundedSender<Deed>,
    /// Bytes on their way out.
    waiting: Arc<AtomicUsize>,
}

fn size_of(s: &Deed) -> usize {
    match s {
        Deed::Write { data, .. } | Deed::Packet(data) => data.len(),
        _ => 0,
    }
}

impl Line for Session {
    fn act(&self, a: Action) {
        let Action::Deed(s) = a else { return };
        let size = size_of(&s);
        // A page waits until something has left before it sends more, except
        // with packets, which may be lost.
        let is_packet = matches!(s, Deed::Packet(_));
        let most = if is_packet { MAX_UNREAD } else { MAX_WAITING };
        if self.waiting.fetch_add(size, Ordering::Relaxed) > most {
            self.waiting.fetch_sub(size, Ordering::Relaxed);
            if is_packet {
                return;
            }
            let _ = self.orders.send(Deed::Close(0, String::new()));
            return;
        }
        let _ = self.orders.send(s);
    }
}

impl Net {
    pub(crate) fn connect_way(&self, c: Connect, way: Way, on: Listener) -> Box<dyn Line> {
        let failed = |why: String| Event::Closed { code: 1006, reason: why, clean: false };
        let t = match self.transport() {
            Ok(t) => t,
            Err(e) => {
                (on.tell)(failed(e));
                return Box::new(crate::socket::Silent);
            }
        };
        let (orders, from_page) = unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let (quick, w, on) = (t.quick.clone(), waiting.clone(), Arc::new(on));
        t.runtime.spawn(async move {
            let end = run(&quick, &c, &way, from_page, &w, &on).await;
            (on.tell)(match end {
                Ok((code, reason)) => Event::News(News::Closed(code, reason)),
                Err(why) => failed(why),
            });
        });
        Box::new(Session { orders, waiting })
    }
}

/// Believes only certificates that the page knows. The rules are those of the
/// standard: not older than two weeks, and with a key of this kind.
#[derive(Debug)]
struct Known {
    hashes: Vec<Vec<u8>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for Known {
    fn verify_server_cert(
        &self,
        own: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let hash = digest::digest(&digest::SHA256, own);
        let day = |(y, m, d): (u16, u8, u8)| days(i64::from(y), i64::from(m), i64::from(d));
        let today = (now.as_secs() / 86_400) as i64;
        let is_short = Certificate::read(own).is_some_and(|c| {
            let (from, until) = (day(c.from), day(c.until));
            (from..=until).contains(&today) && until - from <= 14
        });
        if is_short && self.hashes.iter().any(|h| h == hash.as_ref()) {
            return Ok(ServerCertVerified::assertion());
        }
        Err(rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer))
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerIncompatible(rustls::PeerIncompatible::Tls13RequiredForQuic))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

pub(crate) fn only_these(hashes: Vec<Vec<u8>>) -> Option<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let b = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().ok()?;
    let known = Arc::new(Known { hashes, provider });
    let mut tls = b.dangerous().with_custom_certificate_verifier(known).with_no_client_auth();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    Some(tls)
}

/// How such a connection treats its streams.
pub(crate) fn transport() -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(VarInt::from_u32(30_000).into()))
        .keep_alive_interval(Some(Duration::from_secs(12)))
        .initial_rtt(Duration::from_millis(100))
        .stream_receive_window(VarInt::from_u32(2 << 20))
        .receive_window(VarInt::from_u32(8 << 20))
        // HTTP/3 needs three more for itself.
        .max_concurrent_uni_streams(VarInt::from_u32(MAX_STREAMS + 3))
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_STREAMS))
        .datagram_receive_buffer_size(Some(1 << 20));
    t
}

/// What the connection gives.
enum In {
    /// Whether it can do it.
    Settings(bool),
    Stream(u64, Option<SendStream>, RecvStream),
    Draining,
}

/// Looks at everything that the server begins.
async fn listen(line: Connection, tell: UnboundedSender<In>) {
    loop {
        let (send, mut recv) = tokio::select! {
            r = line.accept_uni() => match r { Ok(r) => (None, r), Err(_) => return },
            r = line.accept_bi() => match r { Ok((s, r)) => (Some(s), r), Err(_) => return },
        };
        let tell = tell.clone();
        tokio::spawn(async move {
            let Some(kind) = read_number(&mut recv).await else { return };
            match (kind, send) {
                (wire::ONE_WAY, None) => {
                    if let Some(session) = read_number(&mut recv).await {
                        let _ = tell.send(In::Stream(session, None, recv));
                    }
                }
                (wire::BOTH_WAYS, Some(s)) => {
                    if let Some(session) = read_number(&mut recv).await {
                        let _ = tell.send(In::Stream(session, Some(s), recv));
                    }
                }
                (wire::CONTROL, None) => control(recv, &tell).await,
                (wire::TO_DECODER | wire::TO_ENCODER, None) => drop(skip(&mut recv, u64::MAX).await),
                _ => {}
            }
        });
    }
}

async fn control(mut recv: RecvStream, tell: &UnboundedSender<In>) {
    loop {
        let (Some(kind), Some(length)) = (read_number(&mut recv).await, read_number(&mut recv).await) else { return };
        match kind {
            wire::SETTINGS => {
                let Some(body) = read_body(&mut recv, length, MAX_HEADERS).await else { return };
                let (mut at, mut has) = (&body[..], [false; 3]);
                while let (Some(name), Some(value)) = (take_number(&mut at), take_number(&mut at)) {
                    has[0] |= name == wire::EXTENDED_CONNECT && value == 1;
                    has[1] |= name == wire::DATAGRAMS && value == 1;
                    has[2] |= wire::ENABLED.contains(&name) && value > 0;
                }
                // The oldest draft does not ask for the first one.
                let _ = tell.send(In::Settings(has[1] && has[2]));
            }
            wire::GOAWAY => {
                let _ = tell.send(In::Draining);
                if skip(&mut recv, length).await.is_none() {
                    return;
                }
            }
            _ => {
                if skip(&mut recv, length).await.is_none() {
                    return;
                }
            }
        }
    }
}

fn request(c: &Connect) -> Vec<u8> {
    let path = &c.url[url::Position::BeforePath..url::Position::AfterQuery];
    let mut all = vec![
        (":method", "CONNECT".to_string()),
        (":protocol", "webtransport".into()),
        (":scheme", "https".into()),
        (":authority", c.url[url::Position::BeforeHost..url::Position::AfterPort].into()),
        (":path", path.into()),
        ("sec-webtransport-http3-draft02", "1".into()),
        ("origin", c.page.origin().ascii_serialization()),
        ("user-agent", crate::net::user_agent_for(&c.page)),
    ];
    if !c.protocols.is_empty() {
        let quoted = |p: &String| format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""));
        all.push(("wt-available-protocols", c.protocols.iter().map(quoted).collect::<Vec<_>>().join(", ")));
    }
    let mut body = Vec::new();
    let _ = qpack::encode_stateless(&mut body, all.into_iter().map(|(n, v)| HeaderField::new(n, v)));
    frame(wire::HEADERS, &body)
}

/// The answer of the server, after those that only say to wait.
async fn answer(recv: &mut RecvStream) -> Result<Vec<(String, String)>, String> {
    let odd = || "hibás válasz".to_string();
    loop {
        let kind = read_number(recv).await.ok_or_else(odd)?;
        let length = read_number(recv).await.ok_or_else(odd)?;
        if kind != wire::HEADERS {
            skip(recv, length).await.ok_or_else(odd)?;
            continue;
        }
        let body = read_body(recv, length, MAX_HEADERS).await.ok_or_else(odd)?;
        let all = qpack::decode_stateless(&mut &body[..], MAX_HEADERS as u64).map_err(|_| odd())?;
        let text = |b: &[u8]| b.iter().map(|b| char::from(*b)).collect::<String>();
        let all: Vec<(String, String)> = all
            .fields
            .into_iter()
            .map(|f| {
                let (n, v) = f.into_inner();
                (text(&n), text(&v))
            })
            .collect();
        let status = all.iter().find(|(n, _)| n == ":status").map_or("", |(_, v)| v);
        match status.as_bytes().first() {
            Some(b'1') => {}
            Some(b'2') => return Ok(all.into_iter().filter(|(n, _)| !n.starts_with(':')).collect()),
            _ => return Err(format!("a kiszolgáló elutasította ({status})")),
        }
    }
}

/// Waits until the server ends the session, and tells what it said. Nothing if
/// it just breaks off.
async fn farewell(mut recv: RecvStream, tell: UnboundedSender<In>) -> Option<(u32, String)> {
    let mut kept: Vec<u8> = Vec::new();
    loop {
        let Some(kind) = read_number(&mut recv).await else {
            // An orderly end, unless it was reset.
            return matches!(recv.received_reset().await, Ok(None)).then(Default::default);
        };
        let length = read_number(&mut recv).await?;
        if kind != wire::DATA {
            skip(&mut recv, length).await?;
            continue;
        }
        let mut left = length;
        while left > 0 {
            let c = recv.read_chunk(left.min(PIECE as u64) as usize, true).await.ok()??;
            left -= c.bytes.len() as u64;
            kept.extend_from_slice(&c.bytes);
            loop {
                let mut at = &kept[..];
                let (Some(kind), Some(size)) = (take_number(&mut at), take_number(&mut at)) else { break };
                // Nothing that is known here is longer.
                if size > (MAX_REASON + 4) as u64 {
                    return None;
                }
                let size = size as usize;
                let Some(body) = at.get(..size) else { break };
                match kind {
                    wire::CLOSE if size >= 4 => {
                        let (code, reason) = body.split_at(4);
                        let code = u32::from_be_bytes(code.try_into().unwrap_or_default());
                        return Some((code, String::from_utf8_lossy(reason).into_owned()));
                    }
                    wire::DRAIN => drop(tell.send(In::Draining)),
                    _ => {}
                }
                let used = kept.len() - at.len() + size;
                kept.drain(..used);
            }
        }
    }
}

/// One stream, as the main loop knows it.
#[derive(Default)]
struct Stream {
    write: Option<UnboundedSender<Out>>,
    read: Option<UnboundedSender<Back>>,
}

enum Out {
    Data(Vec<u8>, bool),
    Order(i32),
    Reset(u32),
}

enum Back {
    Want,
    Stop(u32),
}

/// Sends what the page gives, until it or the server has enough. Returns what
/// has to be told at the end.
async fn write(n: u64, to: &mut SendStream, orders: &mut UnboundedReceiver<Out>, shared: &Shared) -> Option<News> {
    let stopped = to.stopped();
    tokio::pin!(stopped);
    let mut later = std::collections::VecDeque::new();
    loop {
        let order = match later.pop_front() {
            Some(o) => Some(o),
            None => tokio::select! {
                biased;
                r = &mut stopped => return r.ok()?.map(|code| News::Stopped(n, from_wire(code))),
                o = orders.recv() => o,
            },
        };
        match order {
            Some(Out::Data(d, last)) => {
                let _size = Counted(&shared.waiting, d.len());
                let mut at = 0;
                while at < d.len() {
                    tokio::select! {
                        biased;
                        r = &mut stopped => return r.ok()?.map(|code| News::Stopped(n, from_wire(code))),
                        // Whoever changes their mind does not have to wait for
                        // a server that does not read.
                        Some(o) = orders.recv() => match o {
                            Out::Reset(code) => {
                                let _ = to.reset(to_wire(code));
                                return None;
                            }
                            o => later.push_back(o),
                        },
                        r = to.write(&d[at..]) => at += r.ok()?,
                    }
                }
                if last {
                    let _ = to.finish();
                    // Everything has arrived.
                    return Some(match stopped.await.ok()? {
                        Some(code) => News::Stopped(n, from_wire(code)),
                        None => News::Wrote(n),
                    });
                }
                (shared.on.tell)(Event::News(News::Wrote(n)));
            }
            Some(Out::Order(o)) => drop(to.set_priority(o)),
            Some(Out::Reset(code)) => {
                let _ = to.reset(to_wire(code));
                return None;
            }
            None => {
                let _ = to.reset(VarInt::from_u32(wire::GONE));
                return None;
            }
        }
    }
}

/// So many bytes do not wait any more when this ends.
struct Counted<'a>(&'a AtomicUsize, usize);

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::Relaxed);
    }
}

async fn read(n: u64, mut from: RecvStream, mut orders: UnboundedReceiver<Back>, on: Arc<Listener>) {
    let news = |e| (on.tell)(Event::News(e));
    while let Some(o) = orders.recv().await {
        let Back::Want = o else {
            if let Back::Stop(code) = o {
                let _ = from.stop(to_wire(code));
            }
            return;
        };
        // Whoever asks for more without taking what is there has to wait.
        while (on.waiting)() > MAX_UNREAD {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if orders.is_closed() {
                return;
            }
        }
        let got = tokio::select! {
            r = from.read_chunk(PIECE, true) => r,
            Some(Back::Stop(code)) = orders.recv() => {
                let _ = from.stop(to_wire(code));
                return;
            }
        };
        match got {
            Ok(Some(c)) => news(News::Data { stream: n, data: c.bytes.to_vec(), last: false }),
            Ok(None) => return news(News::Data { stream: n, data: Vec::new(), last: true }),
            Err(ReadError::Reset(code)) => return news(News::Reset(n, from_wire(code))),
            Err(_) => return,
        }
    }
    let _ = from.stop(VarInt::from_u32(wire::GONE));
}

type Streams = HashMap<u64, Stream>;

/// Goes on until one side has enough. Tells what was said at the end.
async fn run(
    quick: &Quick,
    c: &Connect,
    way: &Way,
    mut orders: UnboundedReceiver<Deed>,
    waiting: &Arc<AtomicUsize>,
    on: &Arc<Listener>,
) -> Result<(u32, String), String> {
    let begin = async {
        let line = quick.own_line(&c.url, way).await?;
        let (tell, mut from_line) = unbounded_channel();
        tokio::spawn(listen(line.clone(), tell.clone()));
        let lost = |e: String| format!("a kapcsolat megszakadt: {e}");
        let mut control = line.open_uni().await.map_err(|e| lost(e.to_string()))?;
        let mut settings = Vec::new();
        for (name, value) in [(wire::EXTENDED_CONNECT, 1), (wire::DATAGRAMS, 1)] {
            number(&mut settings, name);
            number(&mut settings, value);
        }
        for name in &wire::ENABLED[..3] {
            number(&mut settings, *name);
            number(&mut settings, 1);
        }
        let mut hello = Vec::new();
        number(&mut hello, wire::CONTROL);
        hello.extend(frame(wire::SETTINGS, &settings));
        control.write_all(&hello).await.map_err(|e| lost(e.to_string()))?;
        let mut early = Vec::new();
        loop {
            match from_line.recv().await {
                Some(In::Settings(true)) => break,
                Some(In::Settings(false)) => return Err("a kiszolgáló nem ismeri".into()),
                Some(i) => early.push(i),
                None => return Err(lost(String::new())),
            }
        }
        let (mut send, mut recv) = line.open_bi().await.map_err(|e| lost(e.to_string()))?;
        send.write_all(&request(c)).await.map_err(|e| lost(e.to_string()))?;
        let said = answer(&mut recv).await?;
        Ok((line, control, tell, from_line, early, send, recv, said))
    };
    let begun = tokio::select! {
        r = timeout(CONNECTING, begin) => r.map_err(|_| "nincs válasz".to_string())??,
        // Whoever closes it before does not want to know more.
        () = async { while !matches!(orders.recv().await, None | Some(Deed::Close(..))) {} } => {
            return Err("nem kell már".into());
        }
    };
    let (line, _control, tell, mut from_line, early, mut send, recv, said) = begun;
    early.into_iter().for_each(|i| drop(tell.send(i)));
    let session = VarInt::from(send.id()).into_inner();
    let mut head = Vec::new();
    number(&mut head, session / 4);
    let most = line.max_datagram_size().map_or(0, |n| n.saturating_sub(head.len())) as u32;
    let chosen = said.iter().find(|(n, _)| n == "wt-protocol").map(|(_, v)| v.trim().trim_matches('"').to_string());
    let chosen = chosen.filter(|p| c.protocols.contains(p)).unwrap_or_default();
    (on.tell)(Event::News(News::Ready(most, chosen, said)));

    let (news, mut to_tell) = unbounded_channel::<Event>();
    let page = on.clone();
    let on_stream =
        Listener { tell: Box::new(move |e| drop(news.send(e))), waiting: Box::new(move || (page.waiting)()) };
    let (done, mut from_done) = unbounded_channel();
    let shared = Shared { on: Arc::new(on_stream), waiting: waiting.clone(), done };
    let (opened, mut from_open) = unbounded_channel::<(u64, i32, Option<(SendStream, Option<RecvStream>)>)>();
    let mut streams: Streams = HashMap::default();
    let mut next = 1u64;
    let end = farewell(recv, tell);
    tokio::pin!(end);
    let r = loop {
        tokio::select! {
            o = orders.recv() => match o {
                None => {
                    goodbye(&mut send, 0, "").await;
                    let _ = timeout(GOODBYE, &mut end).await;
                    break Ok(Default::default());
                }
                Some(Deed::Close(code, reason)) => {
                    goodbye(&mut send, code, &reason).await;
                    let _ = timeout(GOODBYE, &mut end).await;
                    break Ok((code, reason));
                }
                Some(Deed::Open { stream, both, order }) => {
                    if stream % 2 == 1 || streams.len() >= MAX_OPEN || streams.contains_key(&stream) {
                        continue;
                    }
                    streams.insert(stream, Stream::default());
                    let (line, opened) = (line.clone(), opened.clone());
                    tokio::spawn(async move {
                        let _ = opened.send((stream, order, open(&line, both, session).await));
                    });
                }
                Some(Deed::Packet(data)) => {
                    waiting.fetch_sub(data.len(), Ordering::Relaxed);
                    // Too long ones are lost, as the standard has it.
                    let _ = line.send_datagram([&head[..], &data].concat().into());
                }
                Some(Deed::Export { number, label, context, length }) => {
                    let mut out = vec![0; length.min(4096) as usize];
                    let (Ok(l), Ok(c)) = (u8::try_from(label.len()), u8::try_from(context.len())) else { continue };
                    let context = [&session.to_be_bytes()[..], &[l], &label, &[c], &context].concat();
                    if (on.waiting)() < MAX_UNREAD
                        && line.export_keying_material(&mut out, b"EXPORTER-WebTransport", &context).is_ok() {
                        (on.tell)(Event::News(News::Exported(number, out)));
                    }
                }
                Some(Deed::Order(n, o)) => tell_writer(&streams, n, Out::Order(o), waiting),
                Some(Deed::Write { stream, data, last }) => tell_writer(&streams, stream, Out::Data(data, last), waiting),
                Some(Deed::Reset(n, code)) => tell_writer(&streams, n, Out::Reset(code), waiting),
                Some(Deed::Want(n)) => tell_reader(&streams, n, Back::Want),
                Some(Deed::Stop(n, code)) => tell_reader(&streams, n, Back::Stop(code)),
            },
            Some((n, order, made)) = from_open.recv() => {
                let Some((s, r)) = made else { continue };
                let _ = s.set_priority(order);
                if let Some(st) = streams.get_mut(&n) {
                    *st = begin_stream(n, Some(s), r, &shared);
                    (on.tell)(Event::News(News::Opened(n)));
                }
            }
            Some(e) = to_tell.recv() => (on.tell)(e),
            Some((n, is_write)) = from_done.recv() => {
                if let Some(s) = streams.get_mut(&n) {
                    if is_write { s.write = None } else { s.read = None }
                    if s.write.is_none() && s.read.is_none() {
                        streams.remove(&n);
                    }
                }
            }
            Some(i) = from_line.recv() => match i {
                In::Draining => (on.tell)(Event::News(News::Draining)),
                In::Settings(_) => {}
                i @ In::Stream(..) => {
                    if let Some((n, both)) = came(i, session, &mut next, &mut streams, &shared) {
                        (on.tell)(Event::News(News::Came(n, both)));
                    }
                }
            },
            d = line.read_datagram() => match d {
                Ok(mut d) => {
                    if take_number(&mut d) == Some(session / 4) && (on.waiting)() < MAX_UNREAD {
                        (on.tell)(Event::News(News::Packet(d.to_vec())));
                    }
                }
                Err(e) => break Err(format!("a kapcsolat megszakadt: {e}")),
            },
            said = &mut end => {
                // If the connection is gone nobody has said anything.
                let _ = send.finish();
                while let Ok(i) = from_line.try_recv() {
                    if let In::Draining = i {
                        (on.tell)(Event::News(News::Draining));
                    }
                }
                break said.ok_or_else(|| "a kapcsolat megszakadt".to_string());
            }
        }
    };
    line.close(VarInt::from_u32(wire::NO_ERROR), b"");
    r
}

/// The bytes that every stream of a session begins with.
async fn open(line: &Connection, both: bool, session: u64) -> Option<(SendStream, Option<RecvStream>)> {
    let (mut s, r) = if both {
        let (s, r) = line.open_bi().await.ok()?;
        (s, Some(r))
    } else {
        (line.open_uni().await.ok()?, None)
    };
    let mut head = Vec::new();
    number(&mut head, if both { wire::BOTH_WAYS } else { wire::ONE_WAY });
    number(&mut head, session);
    s.write_all(&head).await.ok()?;
    Some((s, r))
}

/// What the tasks of the streams have in common.
#[derive(Clone)]
struct Shared {
    on: Arc<Listener>,
    waiting: Arc<AtomicUsize>,
    /// Which side of which stream has ended.
    done: UnboundedSender<(u64, bool)>,
}

fn begin_stream(n: u64, s: Option<SendStream>, r: Option<RecvStream>, shared: &Shared) -> Stream {
    let write = s.map(|mut s| {
        let (tx, mut rx) = unbounded_channel();
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Some(e) = write(n, &mut s, &mut rx, &shared).await {
                (shared.on.tell)(Event::News(e));
            }
            // Nobody sends what comes after that.
            rx.close();
            while let Some(o) = rx.recv().await {
                if let Out::Data(d, _) = o {
                    drop(Counted(&shared.waiting, d.len()));
                }
            }
            let _ = shared.done.send((n, true));
        });
        tx
    });
    let read = r.map(|r| {
        let (tx, rx) = unbounded_channel();
        let (on, done) = (shared.on.clone(), shared.done.clone());
        tokio::spawn(async move {
            read(n, r, rx, on).await;
            let _ = done.send((n, false));
        });
        tx
    });
    Stream { write, read }
}

/// A stream of the server.
fn came(i: In, session: u64, next: &mut u64, streams: &mut Streams, shared: &Shared) -> Option<(u64, bool)> {
    let In::Stream(to, s, mut r) = i else { return None };
    if to != session || streams.len() >= MAX_OPEN {
        let _ = r.stop(VarInt::from_u32(wire::REJECTED));
        return None;
    }
    let (n, both) = (*next, s.is_some());
    *next += 2;
    streams.insert(n, begin_stream(n, s, Some(r), shared));
    Some((n, both))
}

fn tell_writer(streams: &Streams, n: u64, o: Out, waiting: &AtomicUsize) {
    let size = if let Out::Data(d, _) = &o { d.len() } else { 0 };
    if streams.get(&n).and_then(|s| s.write.as_ref()).is_none_or(|w| w.send(o).is_err()) {
        waiting.fetch_sub(size, Ordering::Relaxed);
    }
}

fn tell_reader(streams: &Streams, n: u64, o: Back) {
    if let Some(r) = streams.get(&n).and_then(|s| s.read.as_ref()) {
        let _ = r.send(o);
    }
}

async fn goodbye(send: &mut SendStream, code: u32, reason: &str) {
    let mut body = code.to_be_bytes().to_vec();
    body.extend_from_slice(reason.as_bytes());
    let bye = frame(wire::DATA, &frame(wire::CLOSE, &body));
    let _ = timeout(GOODBYE, send.write_all(&bye)).await;
    let _ = send.finish();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, channel};

    #[test]
    fn numbers() {
        for n in [0, 63, 64, 16_383, 16_384, 1 << 30, (1 << 62) - 1] {
            let mut out = Vec::new();
            number(&mut out, n);
            assert_eq!(take_number(&mut &out[..]), Some(n));
            assert_eq!(take_number(&mut &out[..out.len() - 1]), None);
        }
        for n in [0, 1, 29, 30, 31, 255, 256, 65_535, u32::MAX] {
            assert_eq!(from_wire(to_wire(n)), n);
        }
        assert_eq!(to_wire(u32::MAX).into_inner(), 0x52E5_AC98_3162);
        assert_eq!((from_wire(VarInt::from_u32(5)), from_wire(VarInt::MAX)), (0, 0));
    }

    /// A server that takes any stream, and after the greeting says `control` and
    /// answers requests with `answer`. Then it sends back what it gets.
    async fn serve(line: quinn::Incoming, control: Vec<u8>, answer: Vec<u8>) {
        let Ok(line) = line.await else { return };
        let mut own = line.open_uni().await.expect("a stream");
        let _ = own.write_all(&control).await;
        let Ok((mut say, mut ask)) = line.accept_bi().await else { return };
        let _ = ask.read_chunk(PIECE, true).await;
        let _ = say.write_all(&answer).await;
        loop {
            tokio::select! {
                s = line.accept_bi() => {
                    let Ok((mut to, mut from)) = s else { return };
                    tokio::spawn(async move {
                        let (kind, session) = (read_number(&mut from).await, read_number(&mut from).await);
                        assert_eq!((kind, session), (Some(wire::BOTH_WAYS), Some(0)));
                        while let Ok(Some(c)) = from.read_chunk(PIECE, true).await {
                            let _ = to.write_all(&c.bytes).await;
                        }
                        let _ = to.finish();
                    });
                }
                d = line.read_datagram() => match d {
                    Ok(d) => drop(line.send_datagram(d)),
                    Err(_) => return,
                },
                // The farewell comes back as well.
                c = ask.read_chunk(PIECE, true) => match c {
                    Ok(Some(c)) => drop(say.write_all(&c.bytes).await),
                    _ => return drop(say.finish()),
                },
            }
        }
    }

    struct Page {
        line: Box<dyn Line>,
        news: Receiver<Event>,
        /// Bytes that it has not taken yet.
        unread: Arc<AtomicUsize>,
    }

    impl Page {
        fn next(&self) -> Event {
            self.news.recv_timeout(Duration::from_secs(20)).expect("something happens")
        }
    }

    /// What a page sees that asks such a server.
    fn page(control: Vec<u8>, answer: Vec<u8>, is_known: bool) -> Page {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let mut made = rcgen::CertificateParams::new(vec!["localhost".to_string()]).expect("a name");
        let mut name = rcgen::DistinguishedName::new();
        name.push(rcgen::DnType::CommonName, "teszt");
        made.distinguished_name = name;
        let now = std::time::SystemTime::now();
        let day = Duration::from_secs(86_400);
        (made.not_before, made.not_after) = ((now - day).into(), (now + day * 5).into());
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("a key");
        let der = made.self_signed(&key).expect("a certificate").der().clone();
        let mut hash = digest::digest(&digest::SHA256, &der).as_ref().to_vec();
        if !is_known {
            hash[7] ^= 1;
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let b = rustls::ServerConfig::builder_with_provider(provider).with_safe_default_protocol_versions();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der());
        let b = b.expect("versions").with_no_client_auth();
        let mut tls = b.with_single_cert(vec![der], key.into()).expect("a server");
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let tls = quinn::crypto::rustls::QuicServerConfig::try_from(tls).expect("for packets");
        let config = quinn::ServerConfig::with_crypto(Arc::new(tls));
        let net = Net::default();
        let t = net.transport().expect("a network");
        let _inside = t.runtime.enter();
        let e = quinn::Endpoint::server(config, SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("a socket");
        let port = e.local_addr().expect("a place").port();
        t.runtime.spawn(async move {
            while let Some(c) = e.accept().await {
                tokio::spawn(serve(c, control.clone(), answer.clone()));
            }
        });
        let parse = |s: &str| url::Url::parse(s).expect("an address");
        let c = Connect {
            url: parse(&format!("https://127.0.0.1:{port}/a?b")),
            page: parse("https://a.hu/"),
            protocols: Vec::new(),
            way: Some(Way { hashes: vec![hash] }),
        };
        let (tell, news) = channel();
        let tell = Mutex::new(tell);
        let unread = Arc::new(AtomicUsize::new(0));
        let left = unread.clone();
        let on = Listener {
            tell: Box::new(move |e| drop(tell.lock().expect("lock").send(e))),
            waiting: Box::new(move || left.load(Ordering::Relaxed)),
        };
        let line = net.connect(c, "a.hu", on);
        // The network goes on without the page.
        std::mem::forget(net);
        Page { line, news, unread }
    }

    fn settings(all: &[(u64, u64)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (n, v) in all {
            number(&mut body, *n);
            number(&mut body, *v);
        }
        [vec![0], frame(wire::SETTINGS, &body)].concat()
    }

    fn good() -> Vec<u8> {
        settings(&[(wire::EXTENDED_CONNECT, 1), (wire::DATAGRAMS, 1), (wire::ENABLED[0], 1)])
    }

    fn says(status: &str) -> Vec<u8> {
        let mut body = Vec::new();
        qpack::encode_stateless(&mut body, [HeaderField::new(":status", status), HeaderField::new("x-a", "b")])
            .expect("packed");
        frame(wire::HEADERS, &body)
    }

    #[test]
    fn there_and_back() {
        let p = page(good(), says("200"), true);
        let first = p.next();
        let Event::News(News::Ready(most, _, said)) = first else { panic!("{first:?}") };
        assert!(most > 1000 && said == [("x-a".to_string(), "b".to_string())]);
        let act = |d| p.line.act(Action::Deed(d));
        act(Deed::Open { stream: 2, both: true, order: 3 });
        assert_eq!(p.next(), Event::News(News::Opened(2)));
        let sent: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7) as u8).collect();
        for (i, part) in sent.chunks(1 << 20).enumerate() {
            act(Deed::Write { stream: 2, data: part.to_vec(), last: i == 2 });
        }
        act(Deed::Want(2));
        let (mut got, mut wrote) = (Vec::new(), 0);
        loop {
            match p.next() {
                Event::News(News::Wrote(2)) => wrote += 1,
                Event::News(News::Data { stream: 2, data, last }) => {
                    got.extend(data);
                    if last {
                        break;
                    }
                    act(Deed::Want(2));
                }
                e => panic!("{e:?}"),
            }
        }
        assert!(got == sent && wrote >= 2);
        while wrote < 3 {
            assert_eq!(p.next(), Event::News(News::Wrote(2)));
            wrote += 1;
        }
        // Nothing comes to a page that takes nothing, however often it asks.
        act(Deed::Open { stream: 4, both: true, order: 0 });
        assert_eq!(p.next(), Event::News(News::Opened(4)));
        p.unread.store(MAX_UNREAD + 1, Ordering::Relaxed);
        act(Deed::Write { stream: 4, data: vec![5; 10], last: false });
        assert_eq!(p.next(), Event::News(News::Wrote(4)));
        (0..50).for_each(|_| act(Deed::Want(4)));
        act(Deed::Packet(b"lost".to_vec()));
        act(Deed::Export { number: 8, label: vec![1], context: vec![2], length: 20 });
        assert!(p.news.recv_timeout(Duration::from_millis(400)).is_err());
        p.unread.store(0, Ordering::Relaxed);
        assert!(matches!(p.next(), Event::News(News::Data { stream: 4, last: false, .. })));
        act(Deed::Packet(b"abc".to_vec()));
        assert_eq!(p.next(), Event::News(News::Packet(b"abc".to_vec())));
        act(Deed::Export { number: 9, label: vec![1], context: vec![2], length: 20 });
        assert!(matches!(p.next(), Event::News(News::Exported(9, d)) if d.len() == 20 && d != [0; 20]));
        // Nonsense from a page.
        act(Deed::Open { stream: 3, both: true, order: 0 });
        for n in [2, 3, 77] {
            act(Deed::Write { stream: n, data: vec![1], last: true });
            act(Deed::Want(n));
            act(Deed::Stop(n, 1));
            act(Deed::Reset(n, 1));
        }
        act(Deed::Close(7, "ennyi".into()));
        assert_eq!(p.next(), Event::News(News::Closed(7, "ennyi".into())));
    }

    #[test]
    fn what_servers_say_at_the_end() {
        let bye = |body: &[u8]| [says("200"), frame(wire::DATA, body)].concat();
        let drain = frame(wire::DRAIN, b"");
        let last = [&5u32.to_be_bytes()[..], b"szia"].concat();
        let p = page(good(), bye(&[frame(0x99, b"x"), drain, frame(wire::CLOSE, &last)].concat()), true);
        assert!(matches!(p.next(), Event::News(News::Ready(..))));
        assert_eq!(p.next(), Event::News(News::Draining));
        assert_eq!(p.next(), Event::News(News::Closed(5, "szia".into())));
        // Longer than anything that has a meaning.
        let p = page(good(), bye(&[0x68, 0x43, 0xBF, 0xFF, 0xFF, 0xFF]), true);
        assert!(matches!(p.next(), Event::News(News::Ready(..))));
        assert!(matches!(p.next(), Event::Closed { code: 1006, .. }));
    }

    #[test]
    fn servers_that_cannot_do_it() {
        let huge = [&[0u8, 4][..], &[0xFF; 8]].concat();
        let bad_head = frame(wire::HEADERS, &[0xFF; 40]);
        let early = [says("103"), says("404")].concat();
        for (control, answer, is_known) in [
            (good(), says("200"), false),
            (good(), early, true),
            (good(), bad_head, true),
            (good(), [&[1u8][..], &[0xFF; 8]].concat(), true),
            (settings(&[(wire::EXTENDED_CONNECT, 1)]), says("200"), true),
        ] {
            let p = page(control, answer, is_known);
            assert!(matches!(p.next(), Event::Closed { code: 1006, .. }));
        }
        // It would wait for the settings; the page does not.
        let p = page(huge, says("200"), true);
        p.line.act(Action::Deed(Deed::Close(0, String::new())));
        assert!(matches!(p.next(), Event::Closed { code: 1006, .. }));
    }
}
