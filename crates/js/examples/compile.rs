//! How long reading a script takes: `compile FILE`. Once with functions left
//! out until they are called, and once as a whole.

use fastshark_js::{code::Source, compiler, parser};
use std::time::Instant;

#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let Some(text) = std::env::args().nth(1).and_then(|f| std::fs::read_to_string(f).ok()) else { return };
    let work = move || {
        for (name, from) in [("lazy", parser::LAZY_FROM), ("whole", u32::MAX)] {
            for _ in 0..3 {
                let source = Source::new("x", &text);
                let t = Instant::now();
                let p = parser::parse_lazily(&text, false, from).expect("syntax");
                let read = t.elapsed();
                let t = Instant::now();
                let code = compiler::compile(&p, source).expect("code");
                println!("{name:>6}: read {read:.0?}, compile {:.0?}, {} KB", t.elapsed(), code.memory() >> 10);
            }
        }
    };
    let _ = std::thread::Builder::new().stack_size(256 << 20).spawn(work).map(|t| t.join());
}
