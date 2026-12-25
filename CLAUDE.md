# Fastshark

Saját böngészőmotor Rustban. A terv és a következő lépés: `docs/TERV.md`. A dokumentáció és a felület magyar, a
kódbeli megjegyzések angolok.

- Fejlesztés közben: `cargo build --profile fast` (a `--release` percekig tart).
- A böngésző saját szkriptje után (`prelude.js`): `cargo run -p fastshark-js --example contents crates/engine/src/script/prelude.js crates/engine/src/script/prelude.txt`.
- Ellenőrzés: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Kinézet: `fastshark --screenshot ki.png tests/pages/basics.html`, összevetve egy Chromium-képernyőképpel.
- Memória: `fastshark --bench-tabs 20 CÍM`, `--isolate` kapcsolóval és anélkül.
- Alapból csak Windowsra építünk; macOS és Linux csak kérésre (`workflow_dispatch`) vagy kiadáskor.
- A haladást a `docs/allapot.json` tartja (`kesz`: becsült százalék lépésenként, `suly`: a lépés aránya az egészben).
  Munka közben frissítsd; a beszélgetés feletti jelző ebből olvas.
- Elszigetelés: `fastshark --self-test` (Linuxon a rendszer oldali korlátozás nélkül). A böngésző folyamata (`sites.rs`) semmit
  sem hisz el, amit egy webhely folyamata (`site.rs`) állít; új kérésnél (`proto.rs`) ez is ellenőrzendő.
- Megosztás csak egy webhelyen belül lehet (`store.rs`); webhelyek között adatvédelmi okból soha.
- Ellenséges bemenet nem okozhat összeomlást: minden elemzőhöz tartozik ilyen teszt.
