fn rss() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    s.lines().find(|l| l.starts_with("RssAnon")).unwrap().split_whitespace().nth(1).unwrap().parse::<f64>().unwrap()
        / 1024.0
}
fn main() {
    let a = rss();
    let v: Vec<_> = (0..20).map(|_| fastshark_js::vm::Vm::new()).collect();
    println!(
        "bare vm {:.2} MB, objects {}, atoms {}",
        (rss() - a) / 20.0,
        v[0].heap.object_count(),
        v[0].heap.atoms.len()
    );
    println!("object {} bytes", v[0].heap.object_size());
}
