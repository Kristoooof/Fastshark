#[test]
fn the_table_of_contents_is_new() {
    let new = fastshark_js::parser::contents(include_str!("prelude.js"), 80).expect("valid");
    assert!(
        new == include_str!("prelude.txt"),
        "prelude.js has changed. Run: cargo run -p fastshark-js --example contents \
         crates/engine/src/script/prelude.js crates/engine/src/script/prelude.txt"
    );
}
