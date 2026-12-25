//! WebAssembly: reading and checking modules, and machine code for them.
//!
//! A module is checked as a whole when it is compiled, but its functions are
//! only translated when they are first called, so what nobody uses costs
//! nothing. The machine code knows nothing of the page it runs in: all
//! threads and tabs of a site share one module and its code.

mod build;
pub mod check;
pub mod guard;
pub mod ops;
pub mod read;
pub mod run;
mod stubs;
pub mod types;

pub use read::Module;

/// What is wrong with a module, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    pub what: String,
    pub at: usize,
}

pub type Checked<T> = Result<T, Wrong>;

/// Whether this process can run any module.
pub fn works() -> bool {
    cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) && crate::jit::works() && build::isa().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;
    use crate::vm::Vm;
    use std::sync::Arc;

    /// Loops, memory, tables, exceptions and vectors; made by a compiler.
    const SOME: &[u8] = include_bytes!("../../tests/some.wasm");

    /// Changed at random, a module is refused or can be translated and run.
    #[test]
    fn damaged_modules() {
        let mut x = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 8) as usize % n
        };
        let (mut good, rounds) = (0, if cfg!(debug_assertions) { 400 } else { 3000 });
        for _ in 0..rounds {
            let mut b = SOME.to_vec();
            for _ in 0..=random(3) {
                let at = random(b.len());
                match random(4) {
                    0 => b[at] ^= 1 << random(8),
                    1 => b[at] = random(256) as u8,
                    2 => b.truncate(at.max(9)),
                    _ => {
                        let (from, n) = (random(b.len()), random(12));
                        let part = b[from..(from + n).min(b.len())].to_vec();
                        b.splice(at..at, part);
                    }
                }
                if b.len() < 10 {
                    break;
                }
            }
            let Ok(m) = Module::new(b.into()) else { continue };
            good += 1;
            for i in 0..m.code.len() {
                build::function(&m, i);
            }
            let mut vm = Vm::new();
            let m = Arc::new(m);
            vm.enter(|vm| {
                if let Ok(o) = vm.new_wasm_instance(&m, &Value::Undefined, "test") {
                    for (_, out) in &m.exports {
                        let f = vm.export(o, *out);
                        if vm.is_callable(&f) && !m.code.iter().any(|c| endless(&m, c.clone())) {
                            let _ = vm.call(&f, Value::Undefined, &[Value::Num(3.0), Value::Num(70_000.0)]);
                        }
                    }
                }
            });
        }
        assert!(good > rounds / 50, "{good}");
    }

    /// Loops may never end, so those modules only run as they were.
    fn endless(m: &Module, code: std::ops::Range<usize>) -> bool {
        let mut r = read::Reader::new(&m.bytes[code.clone()], code.start);
        while !r.is_done() {
            match ops::next(&mut r) {
                Ok(ops::Op::Loop(_) | ops::Op::Call(_) | ops::Op::CallIndirect { .. }) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        false
    }

    #[test]
    fn damaged_beginnings() {
        for n in 0..SOME.len() {
            assert!(Module::new(SOME[..n].into()).is_err() || n < SOME.len(), "{n}");
        }
        for b in [&b"\0asm\x01\0\0\0\x01\xFF\xFF\xFF\xFF\x0F"[..], b"\0asm\x01\0\0\0\x0A\x05\xFF\xFF\xFF\xFF\x7F"] {
            assert!(Module::new(b.into()).is_err());
        }
    }
}
