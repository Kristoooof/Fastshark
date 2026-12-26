# Fastshark

Saját böngészőmotor Rustban. A terv és a következő lépés: `docs/TERV.md`. A dokumentáció és a felület magyar, a
kódbeli megjegyzések angolok.

- A fordításhoz NASM is kell (`apt-get install nasm`), az AV1-dekóder gyors részei miatt.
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

## Munkamódszer

A felhasználó ajándékai nyomán (`multica-ai/andrej-karpathy-skills`, `tirth8205/code-review-graph`):

- A legkevesebb kód, ami megoldja a feladatot; csak ahhoz nyúlj, ami a kéréshez kell. Hibához előbb egy próba, amely
  megmutatja, és addig dolgozz, amíg át nem megy.
- Keresgélés helyett kódgráf: `code-review-graph build`, majd `query callers_of NÉV`, `query references_to NÉV`, `impact`.
  Virtuális környezetbe telepítsd, a `CRG_DATA_DIR` mutasson a projekten kívülre, és az `install` parancsát ne futtasd (a
  projekt beállításaiba és a git-horgokba ír). A `dead-code` a típusoknál téved, a függvényeknél hasznos.
