fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Painting walks the page recursively and Windows gives the main thread
    // only 1 MiB of stack; elsewhere it is 8 MiB.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
        let arg = if msvc { "/STACK:8388608" } else { "-Wl,--stack,8388608" };
        println!("cargo:rustc-link-arg-bins={arg}");
    }
}
