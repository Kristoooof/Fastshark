//! A line of TCP to a server that passes packets on, plain or encrypted. Each
//! packet says how long it is.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

/// Packets that may wait until the line is open.
const MAX_WAITING: usize = 64;

pub struct Line {
    pub to: SocketAddr,
    state: Mutex<State>,
}

enum State {
    /// Not open yet.
    Waiting(Vec<Vec<u8>>),
    Plain(TcpStream),
    Safe(TcpStream, Box<rustls::ClientConnection>),
    Closed,
}

fn config() -> Option<Arc<rustls::ClientConfig>> {
    use rustls_platform_verifier::BuilderVerifierExt;
    static ONE: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    let make = || {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let b = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().ok()?;
        Some(Arc::new(b.with_platform_verifier().ok()?.with_no_client_auth()))
    };
    ONE.get_or_init(make).clone()
}

/// The first whole packet in there, or an error if it cannot be one.
fn cut(b: &mut Vec<u8>) -> Result<Option<Vec<u8>>, ()> {
    let [a, _, c, d, ..] = b[..] else { return Ok(None) };
    let length = usize::from(u16::from_be_bytes([c, d]));
    // Questions and answers, or something for a channel.
    let (whole, used) = match a >> 6 {
        0 => (20 + length, 20 + length),
        1 => (4 + length, (4 + length).next_multiple_of(4)),
        _ => return Err(()),
    };
    if b.len() < used {
        return Ok(None);
    }
    let rest = b.split_off(used);
    let mut packet = std::mem::replace(b, rest);
    packet.truncate(whole);
    Ok(Some(packet))
}

/// Something for a channel ends where a whole word does.
fn filled(data: &[u8]) -> Vec<u8> {
    let mut b = data.to_vec();
    if data.first().is_some_and(|a| a >> 6 == 1) {
        b.resize(b.len().next_multiple_of(4), 0);
    }
    b
}

impl State {
    fn write(&mut self, data: &[u8]) -> bool {
        match self {
            State::Plain(s) => s.write_all(&filled(data)).is_ok(),
            State::Safe(s, tls) => {
                tls.writer().write_all(&filled(data)).is_ok() && {
                    while tls.wants_write() {
                        if tls.write_tls(s).is_err() {
                            return false;
                        }
                    }
                    true
                }
            }
            _ => false,
        }
    }
}

impl Line {
    pub fn new(to: SocketAddr) -> Line {
        Line { to, state: Mutex::new(State::Waiting(Vec::new())) }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn send(&self, data: &[u8]) {
        let mut s = self.state();
        if let State::Waiting(all) = &mut *s {
            if all.len() < MAX_WAITING {
                all.push(data.to_vec());
            }
        } else if !s.write(data) {
            Line::shut(&s);
        }
    }

    fn shut(s: &State) {
        if let State::Plain(t) | State::Safe(t, _) = s {
            let _ = t.shutdown(Shutdown::Both);
        }
    }

    pub fn close(&self) {
        let mut s = self.state();
        Line::shut(&s);
        *s = State::Closed;
    }

    /// Opens the line and reads until it is closed.
    pub fn run(&self, name: Option<&str>, take: &mut dyn FnMut(Vec<u8>)) {
        let _ = self.talk(name, take);
        self.close();
    }

    fn talk(&self, name: Option<&str>, take: &mut dyn FnMut(Vec<u8>)) -> Option<()> {
        let mut read = TcpStream::connect_timeout(&self.to, Duration::from_secs(8)).ok()?;
        let _ = read.set_nodelay(true);
        let _ = read.set_write_timeout(Some(Duration::from_secs(5)));
        let mut write = read.try_clone().ok()?;
        let open = match name {
            None => State::Plain(write),
            Some(n) => {
                let name = rustls::pki_types::ServerName::try_from(n.to_string()).ok()?;
                let mut tls = rustls::ClientConnection::new(config()?, name).ok()?;
                let _ = read.set_read_timeout(Some(Duration::from_secs(8)));
                while tls.is_handshaking() {
                    tls.complete_io(&mut write).ok()?;
                }
                let _ = read.set_read_timeout(None);
                State::Safe(write, Box::new(tls))
            }
        };
        {
            let mut s = self.state();
            let State::Waiting(all) = std::mem::replace(&mut *s, open) else {
                Line::shut(&s);
                *s = State::Closed;
                return None;
            };
            for data in all {
                s.write(&data);
            }
        }
        let (mut raw, mut plain) = ([0; 8 << 10], Vec::new());
        loop {
            let n = read.read(&mut raw).ok().filter(|n| *n > 0)?;
            match &mut *self.state() {
                State::Plain(_) => plain.extend_from_slice(&raw[..n]),
                State::Safe(_, tls) => {
                    let mut rest = &raw[..n];
                    while !rest.is_empty() {
                        tls.read_tls(&mut rest).ok()?;
                        let more = tls.process_new_packets().ok()?.plaintext_bytes_to_read();
                        let start = plain.len();
                        plain.resize(start + more, 0);
                        tls.reader().read_exact(&mut plain[start..]).ok()?;
                    }
                }
                _ => return None,
            }
            while let Some(p) = cut(&mut plain).ok()? {
                take(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_in_a_line() {
        let long = |kind: u8, n: u16, more: usize| {
            let [a, b] = n.to_be_bytes();
            let mut v = vec![kind, 1, a, b];
            v.resize(v.len() + more, 7);
            v
        };
        let (ask, data) = (long(0, 8, 24), long(0x40, 5, 5));
        let mut all = [ask.clone(), filled(&data), ask.clone()].concat();
        let last = all.split_off(all.len() - 3);
        assert_eq!((cut(&mut all), cut(&mut all)), (Ok(Some(ask.clone())), Ok(Some(data))));
        assert_eq!(cut(&mut all), Ok(None));
        all.extend(last);
        assert_eq!((cut(&mut all), all.len()), (Ok(Some(ask)), 0));
        assert_eq!(cut(&mut b"\xFFTTP/1.1".to_vec()), Err(()));
    }

    #[test]
    fn there_and_back() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a socket");
        let line = Arc::new(Line::new(server.local_addr().expect("an address")));
        line.send(b"\x40\0\0\x01a");
        let l = line.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || l.run(None, &mut |b| drop(tx.send(b))));
        let (mut s, _) = server.accept().expect("somebody");
        let mut b = [0; 8];
        s.read_exact(&mut b).expect("a packet");
        assert_eq!(&b, b"\x40\0\0\x01a\0\0\0");
        s.write_all(&b[..5]).expect("half of it");
        std::thread::sleep(Duration::from_millis(30));
        s.write_all(&b[5..]).expect("the rest");
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).expect("it came"), b"\x40\0\0\x01a");
        line.close();
        t.join().expect("over");
    }
}
