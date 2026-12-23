# Fastshark

Kis memóriaigényű böngésző saját, Rustban írt motorral. Nem Chromium-, WebKit- vagy Gecko-alapú.

**Állapot: 3. lépés kész.** Modern CSS-t, webbetűket, SVG-t és képeket jelenít meg. Be lehet vele jelentkezni, letölteni,
könyvjelzőt menteni, az oldalon keresni és szöveget másolni.
JavaScript még nincs, ezért a YouTube-hoz hasonló webalkalmazások nem működnek. A teljes út: [docs/TERV.md](docs/TERV.md).

## Letöltés

Minden feltöltött módosítás után a GitHub Actions elkészíti a windowsos programot. A másik kettő az Actions oldalon,
a *Build* → *Run workflow* gombbal vagy egy `v…` címkével indítható. Az
[Actions](../../actions) oldalon a legutóbbi zöld futás alján, az *Artifacts* részben van:

| Rendszer | Fájl |
| --- | --- |
| Windows 10/11 (x64) | `fastshark-windows` → `fastshark.exe` |
| macOS (Apple és Intel) | `fastshark-macos` → `Fastshark-macos.zip` (benne `Fastshark.app`) |
| Linux (x64) | `fastshark-linux` → `fastshark-linux.tar.gz` |

A program nincs digitálisan aláírva, ezért a Windows és a macOS az első indításkor figyelmeztet.
Linuxon X11 alatt szükséges a `libxkbcommon-x11-0` csomag.

## Fordítás

Rust 1.90 vagy újabb kell hozzá.

```bash
cargo run --profile fast
```

A végleges, legkisebb és leggyorsabb változat:

```bash
cargo build --release
```

## Ablak nélkül

```bash
fastshark --screenshot oldal.png --width 1280 --height 800 https://example.com
```

```bash
fastshark --bench-tabs 20 https://example.com
```

Az utóbbi a memóriát méri; az `--isolate` kapcsolóval a lapok nem osztoznak semmin, így látszik a különbség.

## Felépítés

| Hely | Feladat |
| --- | --- |
| `crates/engine/src/html`, `dom.rs` | HTML-elemző, tömör dokumentumfa |
| `crates/engine/src/css`, `style.rs` | CSS-elemző, szelektorok, kaszkád |
| `crates/engine/src/layout` | elrendezés: blokk, sor, float, flex, rács, táblázat, pozicionálás |
| `crates/engine/src/text.rs`, `image.rs`, `paint.rs` | betűk, képek, szoftveres rajzoló (`effects.rs`: szűrők, `svg.rs`: ikonok) |
| `crates/engine/src/net.rs`, `store.rs`, `page.rs` | hálózat, **közös webhelytár**, oldalbetöltés |
| `crates/engine/src/cookies.rs`, `cache.rs`, `downloads.rs` | sütik, lemezes gyorsítótár, letöltések |
| `crates/engine/src/select.rs`, `bidi.rs` | kijelölés és keresés, jobbról balra írás |
| `crates/shell` | ablak, lapok, címsor, képernyőkép, mérés |
