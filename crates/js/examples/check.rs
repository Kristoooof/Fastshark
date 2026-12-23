//! Parses the given files and says how long it took.

fn main() {
    let run = || {
        for path in std::env::args().skip(1) {
            let Ok(src) = std::fs::read_to_string(&path) else { continue };
            let start = std::time::Instant::now();
            let module = path.ends_with(".mjs")
                || path.contains("module") && !path.contains("node_modules/core")
                || path.contains("esm");
            let result = fastshark_js::parser::parse(&src, module);
            let time = start.elapsed();
            let name = path.rsplit('/').next().unwrap_or_default();
            match result {
                Ok(p) => println!("ok   {name}: {} KB, {} statements, {time:.1?}", src.len() / 1024, p.body.len()),
                Err(e) => {
                    let at = e.pos as usize;
                    let line = src.get(..at).map_or(0, |s| s.lines().count());
                    let near: String = src.get(at.saturating_sub(40)..).unwrap_or_default().chars().take(90).collect();
                    println!("FAIL {name}:{line}: {} near {near:?}", e.message);
                }
            }
        }
    };
    let thread = std::thread::Builder::new().stack_size(32 << 20).spawn(run).expect("thread");
    thread.join().expect("no crash");
}
