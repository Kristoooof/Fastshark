//! `CompressionStream` and `DecompressionStream`, chunk by chunk.

use super::nodes::text_value;
use super::{host, world};
use fastshark_js::object::Res;
use fastshark_js::value::Value;
use fastshark_js::vm::{Call, Vm};
use flate2::write::{DeflateEncoder, GzDecoder, GzEncoder, ZlibEncoder};
use flate2::{Compression, Decompress, FlushDecompress, Status};
use std::io::Write;

/// One of them. What comes out collects in the `Vec` inside.
pub enum Packer {
    Gzip(GzEncoder<Vec<u8>>),
    Zlib(ZlibEncoder<Vec<u8>>),
    Raw(DeflateEncoder<Vec<u8>>),
    FromGzip(Box<GzDecoder<Vec<u8>>>, bool),
    /// And whether the end was seen.
    From(Box<Decompress>, bool),
}

/// So many at the same time in one page; the oldest are given up.
const MAX_PACKERS: usize = 4096;
/// So much may come out of one chunk.
const MAX_OUTPUT: usize = 256 << 20;

const BROKEN: &str = "The compressed data was not valid.";
const TRAILING: &str = "Junk found after end of compressed data.";
const TRUNCATED: &str = "Compressed input was truncated.";

impl Packer {
    fn new(packs: bool, format: &str) -> Packer {
        let level = Compression::default();
        match (packs, format) {
            (true, "gzip") => Packer::Gzip(GzEncoder::new(Vec::new(), level)),
            (true, "deflate") => Packer::Zlib(ZlibEncoder::new(Vec::new(), level)),
            (true, _) => Packer::Raw(DeflateEncoder::new(Vec::new(), level)),
            (false, "gzip") => Packer::FromGzip(Box::new(GzDecoder::new(Vec::new())), false),
            (false, f) => Packer::From(Box::new(Decompress::new(f == "deflate")), false),
        }
    }

    /// What comes out. It may be followed by junk, which is an error, but does
    /// not make the rest worthless.
    fn add(&mut self, mut b: &[u8]) -> Result<(Vec<u8>, bool), &'static str> {
        let broken = |_| BROKEN;
        match self {
            Packer::Gzip(e) => {
                e.write_all(b).map_err(broken)?;
                Ok((std::mem::take(e.get_mut()), false))
            }
            Packer::Zlib(e) => {
                e.write_all(b).map_err(broken)?;
                Ok((std::mem::take(e.get_mut()), false))
            }
            Packer::Raw(e) => {
                e.write_all(b).map_err(broken)?;
                Ok((std::mem::take(e.get_mut()), false))
            }
            Packer::FromGzip(d, ended) => {
                while !b.is_empty() {
                    if *ended {
                        return Ok((std::mem::take(d.get_mut()), true));
                    }
                    let n = d.write(b).map_err(broken)?;
                    *ended = n == 0;
                    b = &b[n..];
                    if d.get_ref().len() > MAX_OUTPUT {
                        return Err(BROKEN);
                    }
                }
                Ok((std::mem::take(d.get_mut()), false))
            }
            Packer::From(d, ended) => {
                let mut out = Vec::new();
                loop {
                    if *ended {
                        return Ok((out, !b.is_empty()));
                    }
                    out.reserve(b.len().max(8 << 10));
                    let (before, made) = (d.total_in(), out.len());
                    let status = d.decompress_vec(b, &mut out, FlushDecompress::None).map_err(|_| BROKEN)?;
                    let used = (d.total_in() - before) as usize;
                    b = &b[used..];
                    *ended = status == Status::StreamEnd;
                    if out.len() > MAX_OUTPUT {
                        return Err(BROKEN);
                    }
                    if !*ended && used == 0 && out.len() == made {
                        return if b.is_empty() { Ok((out, false)) } else { Err(BROKEN) };
                    }
                }
            }
        }
    }

    fn end(self) -> Result<Vec<u8>, &'static str> {
        match self {
            Packer::Gzip(e) => e.finish().map_err(|_| BROKEN),
            Packer::Zlib(e) => e.finish().map_err(|_| BROKEN),
            Packer::Raw(e) => e.finish().map_err(|_| BROKEN),
            Packer::FromGzip(d, _) => d.finish().map_err(|_| TRUNCATED),
            Packer::From(_, true) => Ok(Vec::new()),
            Packer::From(..) => Err(TRUNCATED),
        }
    }
}

fn result(vm: &mut Vm, r: Result<Vec<u8>, &str>) -> Value {
    match r {
        Ok(b) => host::buffer(vm, b),
        Err(e) => text_value(e),
    }
}

/// `(compresses, format)`: its number.
pub fn new(vm: &mut Vm, c: Call) -> Res {
    let packs = vm.arg(c, 0).truthy();
    let format = super::nodes::arg_text(vm, c, 1)?;
    let w = world(vm);
    let id = w.id();
    if w.packers.len() >= MAX_PACKERS {
        w.packers.pop_first();
    }
    w.packers.insert(id, Packer::new(packs, &format));
    Ok(Value::Num(id as f64))
}

/// `(number, bytes)`: what comes out, or the text of an error, or both.
pub fn add(vm: &mut Vm, c: Call) -> Res {
    let (id, v) = (vm.arg(c, 0), vm.arg(c, 1));
    let id = vm.to_number(&id)? as u64;
    let b = host::bytes_of(vm, &v).unwrap_or_default();
    let w = world(vm);
    let r = w.packers.get_mut(&id).map_or(Err(BROKEN), |p| p.add(&b));
    if !matches!(r, Ok((_, false))) {
        w.packers.remove(&id);
    }
    if let Ok((b, true)) = r {
        let all = vec![host::buffer(vm, b), text_value(TRAILING)];
        return Ok(Value::Obj(vm.new_array(all)));
    }
    Ok(result(vm, r.map(|r| r.0)))
}

/// `(number)`: the rest.
pub fn end(vm: &mut Vm, c: Call) -> Res {
    let id = vm.arg(c, 0);
    let id = vm.to_number(&id)? as u64;
    let r = world(vm).packers.remove(&id).map_or(Err(BROKEN), Packer::end);
    Ok(result(vm, r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let text: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        for format in ["gzip", "deflate", "deflate-raw"] {
            let mut p = Packer::new(true, format);
            let mut packed = Vec::new();
            text.chunks(7000).for_each(|c| packed.extend(p.add(c).unwrap().0));
            packed.extend(p.end().unwrap());
            for size in [1, 100, packed.len()] {
                let mut p = Packer::new(false, format);
                let mut out = Vec::new();
                packed.chunks(size).for_each(|c| out.extend(p.add(c).unwrap().0));
                out.extend(p.end().unwrap());
                assert!(out == text, "{format} {size}");
            }
            let mut p = Packer::new(false, format);
            p.add(&packed[..packed.len() / 2]).unwrap();
            assert!(p.end().is_err(), "{format}");
            let mut p = Packer::new(false, format);
            p.add(&packed).unwrap();
            assert!(p.add(b"x").unwrap().1, "{format}");
            // Nonsense must not do any harm.
            for i in 0..200u8 {
                let mut p = Packer::new(false, format);
                let mut bad = packed.clone();
                bad[usize::from(i) * 3 % packed.len()] ^= i;
                let _ = p.add(&bad).and_then(|_| p.end());
            }
        }
    }
}
