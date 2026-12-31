//! WebSocket: a line to a server over which both sides send messages.

use crate::cookies::Origin;
use crate::net::{Net, encode_base64, explain, header_of};
use crate::transport::{Deed, News, Way};
use aws_lc_rs::digest;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use url::Url;

/// Longer messages end the connection.
const MAX_MESSAGE: usize = 64 << 20;

#[derive(Clone, Debug)]
pub struct Connect {
    pub url: Url,
    pub page: Url,
    pub protocols: Vec<String>,
    /// For WebTransport instead of a WebSocket.
    pub way: Option<Way>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Open {
        protocol: String,
    },
    Text(String),
    Data(Vec<u8>),
    /// So many bytes have left.
    Sent(u64),
    Closed {
        code: u16,
        reason: String,
        clean: bool,
    },
    News(News),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Text(String),
    Data(Vec<u8>),
    Close(Option<u16>, String),
    Deed(Deed),
}

pub struct Listener {
    pub tell: Box<dyn Fn(Event) + Send + Sync>,
    /// Bytes on the way to the listener. Too many slow the server down.
    pub waiting: Box<dyn Fn() -> usize + Send + Sync>,
}

const MAX_WAITING: usize = 32 << 20;

/// An open line. Dropping it hangs up.
pub trait Line: Send + Sync {
    fn act(&self, a: Action);
}

enum Order {
    Act(Action),
    Pong(Vec<u8>),
    /// The other side said goodbye.
    Bye(Vec<u8>),
    HangUp,
}

struct Own(UnboundedSender<Order>, tokio::task::AbortHandle);

impl Line for Own {
    fn act(&self, a: Action) {
        let _ = self.0.send(Order::Act(a));
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        // What was sent before still has to go out.
        let _ = self.0.send(Order::Act(Action::Close(Some(1001), String::new())));
        let _ = self.0.send(Order::HangUp);
        self.1.abort();
    }
}

impl Net {
    pub fn connect(&self, c: Connect, partition: &str, on: Listener) -> Box<dyn Line> {
        if let Some(r) = &self.remote {
            return r.connect(c, on);
        }
        if let Some(way) = c.way.clone() {
            return self.connect_way(c, way, on);
        }
        let (tx, rx) = unbounded_channel();
        let failed = |on: &Listener, why: String| {
            (on.tell)(Event::Closed { code: 1006, reason: why, clean: false });
        };
        let t = match self.transport() {
            Ok(t) => t,
            Err(e) => {
                failed(&on, e);
                return Box::new(Silent);
            }
        };
        let mut http = c.url.clone();
        let secure = matches!(c.url.scheme(), "wss" | "https");
        let is_local = matches!(c.url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if c.page.scheme() == "https" && !secure && !is_local {
            failed(&on, "titkosítatlan cím".into());
            return Box::new(Silent);
        }
        if http.set_scheme(if secure { "https" } else { "http" }).is_err() {
            failed(&on, "hibás cím".into());
            return Box::new(Silent);
        }
        let mut nonce = [0u8; 16];
        crate::random(&mut nonce);
        let key = encode_base64(&nonce);
        let cross_site = crate::cookies::partition(&http) != partition;
        let from = Origin { partition, cross_site, safe_navigation: false };
        let headers = [
            ("user-agent", crate::net::user_agent_for(&c.page)),
            ("connection", "Upgrade".into()),
            ("upgrade", "websocket".into()),
            ("sec-websocket-version", "13".into()),
            ("sec-websocket-key", key.clone()),
            ("sec-websocket-protocol", c.protocols.join(", ")),
            ("origin", c.page.origin().ascii_serialization()),
            ("cookie", self.cookies.header(&http, from).unwrap_or_default()),
            ("accept-language", self.language.clone().unwrap_or_default()),
            ("cache-control", "no-cache".into()),
        ];
        let mut all = HeaderMap::new();
        for (n, v) in headers {
            if !v.is_empty()
                && let Ok(v) = HeaderValue::from_bytes(v.as_bytes())
            {
                all.insert(HeaderName::from_static(n), v);
            }
        }
        let request = t.upgrades().get(http).headers(all);
        let back = tx.clone();
        let work = async move {
            let r = match request.send().await {
                Ok(r) => r,
                Err(e) => return failed(&on, explain(&e)),
            };
            let protocol = header_of(r.headers(), "sec-websocket-protocol");
            let ok = r.status().as_u16() == 101
                && header_of(r.headers(), "sec-websocket-accept").trim() == expected(&key)
                && (protocol.is_empty() || c.protocols.contains(&protocol));
            if !ok {
                return failed(&on, format!("a kiszolgáló elutasította ({})", r.status().as_u16()));
            }
            let line = match r.upgrade().await {
                Ok(l) => l,
                Err(e) => return failed(&on, explain(&e)),
            };
            (on.tell)(Event::Open { protocol });
            talk(line, rx, back, on).await;
        };
        let task = t.runtime.spawn(work);
        // Once it talks, it ends by itself after saying goodbye.
        Box::new(Own(tx, task.abort_handle()))
    }
}

/// A line that never worked.
pub struct Silent;

impl Line for Silent {
    fn act(&self, _: Action) {}
}

fn expected(key: &str) -> String {
    let text = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    encode_base64(digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, text.as_bytes()).as_ref())
}

async fn talk(
    line: impl AsyncRead + AsyncWrite + Send + 'static,
    orders: UnboundedReceiver<Order>,
    back: UnboundedSender<Order>,
    on: Listener,
) {
    let (from, to) = tokio::io::split(line);
    let on = std::sync::Arc::new(on);
    let writer = tokio::spawn(write(to, orders, on.clone()));
    let (code, reason, clean) = match read(from, &back, &on).await {
        Ok((code, reason)) => (code, reason, true),
        Err(code) => {
            let _ = back.send(Order::Act(Action::Close(Some(code), String::new())));
            (1006, String::new(), false)
        }
    };
    let _ = back.send(Order::HangUp);
    let _ = writer.await;
    (on.tell)(Event::Closed { code, reason, clean });
}

async fn write(mut to: impl AsyncWrite + Unpin, mut orders: UnboundedReceiver<Order>, on: std::sync::Arc<Listener>) {
    let mut said_goodbye = false;
    while let Some(o) = orders.recv().await {
        let (op, body, counts) = match o {
            Order::HangUp => break,
            Order::Act(Action::Deed(_)) => continue,
            _ if said_goodbye => continue,
            Order::Act(Action::Text(t)) => (1, t.into_bytes(), true),
            Order::Act(Action::Data(d)) => (2, d, true),
            Order::Pong(d) => (10, d, false),
            Order::Bye(d) => {
                said_goodbye = true;
                (8, d, false)
            }
            Order::Act(Action::Close(code, reason)) => {
                said_goodbye = true;
                let mut d = code.map(|c| c.to_be_bytes().to_vec()).unwrap_or_default();
                d.extend(reason.as_bytes());
                (8, d, false)
            }
        };
        let n = body.len() as u64;
        if to.write_all(&frame(op, body)).await.is_err() || to.flush().await.is_err() {
            break;
        }
        if counts {
            (on.tell)(Event::Sent(n));
        }
    }
    let _ = to.shutdown().await;
}

/// One message in one piece, masked as clients have to.
fn frame(op: u8, mut body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 14);
    out.push(0x80 | op);
    match body.len() {
        n @ 0..=125 => out.push(0x80 | n as u8),
        n @ 126..=65_535 => {
            out.push(0x80 | 126);
            out.extend((n as u16).to_be_bytes());
        }
        n => {
            out.push(0x80 | 127);
            out.extend((n as u64).to_be_bytes());
        }
    }
    let mut mask = [0u8; 4];
    crate::random(&mut mask);
    out.extend(mask);
    body.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
    out.extend(body);
    out
}

/// Listens until the other side says goodbye, whose words are returned.
/// Mistakes end it with the code to tell the other side.
async fn read(
    mut from: impl AsyncRead + Unpin,
    back: &UnboundedSender<Order>,
    on: &Listener,
) -> Result<(u16, String), u16> {
    let mut message: Option<(bool, Vec<u8>)> = None;
    loop {
        let mut head = [0u8; 2];
        from.read_exact(&mut head).await.map_err(|_| 1006u16)?;
        let (last, op, masked) = (head[0] & 0x80 != 0, head[0] & 15, head[1] & 0x80 != 0);
        let n = match head[1] & 127 {
            126 => u64::from(from.read_u16().await.map_err(|_| 1006u16)?),
            127 => from.read_u64().await.map_err(|_| 1006u16)?,
            n => u64::from(n),
        };
        // Extensions were not agreed on, and servers never mask.
        if head[0] & 0x70 != 0 || masked || op >= 8 && (n > 125 || !last) {
            return Err(1002);
        }
        let so_far = message.as_ref().map_or(0, |m| m.1.len());
        if n > (MAX_MESSAGE - so_far) as u64 {
            return Err(1009);
        }
        // Memory only for what really arrives.
        let mut body = Vec::new();
        let got = (&mut from).take(n).read_to_end(&mut body).await.map_err(|_| 1006u16)?;
        if got as u64 != n {
            return Err(1006);
        }
        match op {
            0 => message.as_mut().ok_or(1002u16)?.1.extend(body),
            1 | 2 if message.is_none() => message = Some((op == 1, body)),
            8 => {
                let code = body.first_chunk::<2>().map_or(1005, |c| u16::from_be_bytes(*c));
                let reason = String::from_utf8(body.get(2..).unwrap_or_default().to_vec()).map_err(|_| 1007u16)?;
                let _ = back.send(Order::Bye(body));
                return Ok((code, reason));
            }
            9 => drop(back.send(Order::Pong(body))),
            10 => {}
            _ => return Err(1002),
        }
        if last
            && op < 8
            && let Some((is_text, body)) = message.take()
        {
            let e =
                if is_text { Event::Text(String::from_utf8(body).map_err(|_| 1007u16)?) } else { Event::Data(body) };
            (on.tell)(e);
            while (on.waiting)() > MAX_WAITING {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn hear(bytes: &[u8]) -> (Result<(u16, String), u16>, Vec<Event>) {
        let all = Arc::new(Mutex::new(Vec::new()));
        let copy = all.clone();
        let on = Listener { tell: Box::new(move |e| copy.lock().expect("lock").push(e)), waiting: Box::new(|| 0) };
        let (tx, _rx) = unbounded_channel();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().expect("runtime");
        let r = rt.block_on(read(bytes, &tx, &on));
        let all = all.lock().expect("lock").clone();
        (r, all)
    }

    #[test]
    fn pieces_become_messages() {
        let bytes = [&[0x01, 2, b'a', b'b', 0x89, 0, 0x80, 1, b'c', 0x82, 1, 7, 0x88, 4, 3, 232][..], b"ok"].concat();
        let (r, all) = hear(&bytes);
        assert_eq!(r, Ok((1000, "ok".into())));
        assert_eq!(all, [Event::Text("abc".into()), Event::Data(vec![7])]);
    }

    #[test]
    fn mistakes_end_it() {
        assert_eq!(hear(&[0x82, 127, 255, 255, 255, 255, 255, 255, 255, 255]).0, Err(1009));
        assert_eq!(hear(&[0x81, 1, 0xFF]).0, Err(1007));
        assert_eq!(hear(&[0x80, 0]).0, Err(1002));
        assert_eq!(hear(&[0xC1, 0]).0, Err(1002));
        assert_eq!(hear(&[0x82, 5, 1]).0, Err(1006));
    }

    #[test]
    fn the_accepted_key() {
        assert_eq!(expected("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!(frame(1, b"hi".to_vec()).len(), 2 + 4 + 2);
        assert_eq!(frame(2, vec![0; 70_000]).len(), 10 + 4 + 70_000);
    }
}
