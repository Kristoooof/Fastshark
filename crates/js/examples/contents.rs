//! `contents SCRIPT TABLE`: writes the table of contents that the engine needs
//! to read its own script quickly.

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(from), Some(to)) = (args.next(), args.next()) else { return eprintln!("contents SCRIPT TABLE") };
    let text = std::fs::read_to_string(from).expect("script");
    let table = fastshark_js::parser::contents(&text, 80).expect("the script is valid");
    std::fs::write(to, table).expect("written");
}
