//! One site crashes and the others go on; a process that a page has taken
//! over cannot reach files, the network or other programs.

use std::process::Command;

#[test]
fn walls_between_sites() {
    let o = Command::new(env!("CARGO_BIN_EXE_fastshark")).arg("--self-test").output().expect("started");
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{text}\n{}", String::from_utf8_lossy(&o.stderr));
    assert!(text.contains("[ok]"));
}
