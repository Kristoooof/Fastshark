//! How messages between the processes are written down. What arrives may come
//! from a process that a web page has taken over, so reading never trusts it:
//! anything odd gives `None`, and the process is stopped.

use fastshark_engine::Url;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

/// Longest message. Large files are downloaded by the browser itself.
const LIMIT: u32 = 512 << 20;

pub struct In<'a>(pub &'a [u8]);

impl<'a> In<'a> {
    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
}

pub trait Wire: Sized {
    fn put(&self, o: &mut Vec<u8>);
    fn take(i: &mut In) -> Option<Self>;
}

macro_rules! numbers {
    ($($t:ty),*) => {
        $(impl Wire for $t {
            fn put(&self, o: &mut Vec<u8>) {
                o.extend_from_slice(&self.to_le_bytes());
            }
            fn take(i: &mut In) -> Option<Self> {
                Some(<$t>::from_le_bytes(i.bytes(size_of::<$t>())?.try_into().ok()?))
            }
        })*
    };
}
numbers!(u8, u16, u32, u64, i16, i32, i64, f32);

impl<T: Wire, const N: usize> Wire for [T; N] {
    fn put(&self, o: &mut Vec<u8>) {
        self.iter().for_each(|v| v.put(o));
    }
    fn take(i: &mut In) -> Option<Self> {
        let all: Option<Vec<T>> = (0..N).map(|_| T::take(i)).collect();
        all?.try_into().ok()
    }
}

impl Wire for usize {
    fn put(&self, o: &mut Vec<u8>) {
        (*self as u64).put(o);
    }
    fn take(i: &mut In) -> Option<Self> {
        u64::take(i)?.try_into().ok()
    }
}

impl Wire for bool {
    fn put(&self, o: &mut Vec<u8>) {
        o.push(u8::from(*self));
    }
    fn take(i: &mut In) -> Option<Self> {
        match u8::take(i)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

/// Bytes that are copied in one piece.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blob(pub Vec<u8>);

impl Wire for Blob {
    fn put(&self, o: &mut Vec<u8>) {
        self.0.len().put(o);
        o.extend_from_slice(&self.0);
    }
    fn take(i: &mut In) -> Option<Self> {
        let n = usize::take(i)?;
        Some(Blob(i.bytes(n)?.to_vec()))
    }
}

impl Wire for String {
    fn put(&self, o: &mut Vec<u8>) {
        self.len().put(o);
        o.extend_from_slice(self.as_bytes());
    }
    fn take(i: &mut In) -> Option<Self> {
        let n = usize::take(i)?;
        std::str::from_utf8(i.bytes(n)?).ok().map(str::to_string)
    }
}

impl Wire for Url {
    fn put(&self, o: &mut Vec<u8>) {
        self.as_str().len().put(o);
        o.extend_from_slice(self.as_str().as_bytes());
    }
    fn take(i: &mut In) -> Option<Self> {
        Url::parse(&String::take(i)?).ok()
    }
}

impl Wire for IpAddr {
    fn put(&self, o: &mut Vec<u8>) {
        o.push(if self.is_ipv4() { 4 } else { 6 });
        match self {
            IpAddr::V4(a) => o.extend(a.octets()),
            IpAddr::V6(a) => o.extend(a.octets()),
        }
    }
    fn take(i: &mut In) -> Option<Self> {
        Some(match u8::take(i)? {
            4 => <[u8; 4]>::try_from(i.bytes(4)?).ok()?.into(),
            6 => <[u8; 16]>::try_from(i.bytes(16)?).ok()?.into(),
            _ => return None,
        })
    }
}

impl Wire for SocketAddr {
    fn put(&self, o: &mut Vec<u8>) {
        self.ip().put(o);
        self.port().put(o);
    }
    fn take(i: &mut In) -> Option<Self> {
        Some(SocketAddr::new(IpAddr::take(i)?, u16::take(i)?))
    }
}

impl Wire for Duration {
    fn put(&self, o: &mut Vec<u8>) {
        (self.as_millis() as u64).put(o);
    }
    fn take(i: &mut In) -> Option<Self> {
        u64::take(i).map(Duration::from_millis)
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.is_some().put(o);
        if let Some(v) = self {
            v.put(o);
        }
    }
    fn take(i: &mut In) -> Option<Self> {
        Some(if bool::take(i)? { Some(T::take(i)?) } else { None })
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, o: &mut Vec<u8>) {
        self.len().put(o);
        self.iter().for_each(|v| v.put(o));
    }
    fn take(i: &mut In) -> Option<Self> {
        let n = usize::take(i)?;
        // Nothing is reserved for a length that may be a lie.
        (0..n).map(|_| T::take(i)).collect()
    }
}

impl<T: Wire> Wire for Arc<T> {
    fn put(&self, o: &mut Vec<u8>) {
        T::put(self, o);
    }
    fn take(i: &mut In) -> Option<Self> {
        T::take(i).map(Arc::new)
    }
}

impl<T: Wire> Wire for Box<T> {
    fn put(&self, o: &mut Vec<u8>) {
        T::put(self, o);
    }
    fn take(i: &mut In) -> Option<Self> {
        T::take(i).map(Box::new)
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, o: &mut Vec<u8>) {
        self.0.put(o);
        self.1.put(o);
    }
    fn take(i: &mut In) -> Option<Self> {
        Some((A::take(i)?, B::take(i)?))
    }
}

/// `wire!(struct Name { field, … })` and
/// `wire!(enum Name { Unit, Tuple(a, b), Struct { x, y }, … })`.
#[macro_export]
macro_rules! wire {
    (struct $t:ident { $($f:ident),* $(,)? }) => {
        impl $crate::wire::Wire for $t {
            fn put(&self, o: &mut Vec<u8>) {
                $($crate::wire::Wire::put(&self.$f, o);)*
            }
            fn take(i: &mut $crate::wire::In) -> Option<Self> {
                Some($t { $($f: $crate::wire::Wire::take(i)?),* })
            }
        }
    };
    (enum $t:ident { $($v:ident $(( $($p:ident),* ))? $({ $($f:ident),* })? ),* $(,)? }) => {
        impl $crate::wire::Wire for $t {
            fn put(&self, o: &mut Vec<u8>) {
                #[repr(u8)]
                enum Tag { $($v),* }
                match self {
                    $($t::$v $(( $($p),* ))? $({ $($f),* })? => {
                        o.push(Tag::$v as u8);
                        $($($crate::wire::Wire::put($p, o);)*)?
                        $($($crate::wire::Wire::put($f, o);)*)?
                    })*
                }
            }
            fn take(i: &mut $crate::wire::In) -> Option<Self> {
                #[repr(u8)]
                enum Tag { $($v),* }
                let tag = <u8 as $crate::wire::Wire>::take(i)?;
                $(if tag == Tag::$v as u8 {
                    $($(let $p = $crate::wire::Wire::take(i)?;)*)?
                    $($(let $f = $crate::wire::Wire::take(i)?;)*)?
                    return Some($t::$v $(( $($p),* ))? $({ $($f),* })?);
                })*
                None
            }
        }
    };
}

pub fn write<T: Wire>(to: &mut impl Write, m: &T) -> std::io::Result<()> {
    let mut o = vec![0; 4];
    m.put(&mut o);
    let n = u32::try_from(o.len() - 4).ok().filter(|n| *n <= LIMIT);
    let n = n.ok_or_else(|| std::io::Error::other("túl hosszú üzenet"))?;
    o[..4].copy_from_slice(&n.to_le_bytes());
    to.write_all(&o)?;
    to.flush()
}

/// The next message. An error is either the end or nonsense.
pub fn read<T: Wire>(from: &mut impl Read) -> std::io::Result<T> {
    read_up_to(from, LIMIT)
}

pub fn read_up_to<T: Wire>(from: &mut impl Read, limit: u32) -> std::io::Result<T> {
    let mut n = [0; 4];
    from.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n);
    let bad = || std::io::Error::other("érthetetlen üzenet");
    if n > limit {
        return Err(bad());
    }
    // Memory is only taken for what really arrives.
    let mut b = Vec::with_capacity((n as usize).min(1 << 20));
    from.take(u64::from(n)).read_to_end(&mut b)?;
    if b.len() != n as usize {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let mut i = In(&b);
    T::take(&mut i).filter(|_| i.0.is_empty()).ok_or_else(bad)
}
