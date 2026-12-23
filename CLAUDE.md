# Fastshark

Saját böngészőmotor Rustban. A terv és a következő lépés: `docs/TERV.md`. A dokumentáció és a felület magyar, a
kódbeli megjegyzések angolok.

- Fejlesztés közben: `cargo build --profile fast` (a `--release` percekig tart).
- Ellenőrzés: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Kinézet: `fastshark --screenshot ki.png tests/pages/basics.html`, összevetve egy Chromium-képernyőképpel.
- Memória: `fastshark --bench-tabs 20 CÍM`, `--isolate` kapcsolóval és anélkül.
- Alapból csak Windowsra építünk; macOS és Linux csak kérésre (`workflow_dispatch`) vagy kiadáskor.
- Megosztás csak egy webhelyen belül lehet (`store.rs`); webhelyek között adatvédelmi okból soha.
- Ellenséges bemenet nem okozhat összeomlást: minden elemzőhöz tartozik ilyen teszt.
