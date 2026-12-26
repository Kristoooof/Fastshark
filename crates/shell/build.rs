/// Says who made this and that it needs no special rights. Windows is more
/// suspicious of programs that say nothing.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
    <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
  </application></compatibility>
</assembly>"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Painting walks the page recursively and Windows gives the main thread
    // only 1 MiB of stack; elsewhere it is 8 MiB.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
        let arg = if msvc { "/STACK:8388608" } else { "-Wl,--stack,8388608" };
        println!("cargo:rustc-link-arg-bins={arg}");
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
        let mut about = winresource::WindowsResource::new();
        about
            .set("ProductName", "Fastshark")
            .set("FileDescription", "Fastshark")
            .set("OriginalFilename", "fastshark.exe");
        about.set("ProductVersion", &version).set("FileVersion", &version).set_manifest(MANIFEST);
        about.compile().expect("the resources of the program");
    }
}
