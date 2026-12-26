# Fastshark

Kis memóriaigényű böngésző saját, Rustban írt motorral. Nem Chromium-, WebKit- vagy Gecko-alapú.

**Állapot: 0.12.1.** Modern CSS-t, webbetűket, SVG-t és képeket jelenít meg, és **saját motorral futtat
JavaScriptet** (nincs benne V8, SpiderMonkey vagy QuickJS). Be lehet vele jelentkezni, letölteni, könyvjelzőt menteni, az
oldalon keresni és szöveget másolni. Nagy webalkalmazások is futnak benne: a **YouTube kezdőlapja betöltődik és
kereshető**. Videót és hangot is lejátszik (H.264, VP9, AV1, HDR; AAC, Opus, MP3, FLAC, Vorbis), a mezőket, fájlfeltöltést és a jobb gombos menüt is ismeri. Minden webhely külön, korlátozott jogú folyamatban fut: ha az egyik
összeomlik, a többi megy tovább. A 10 perce nem nézett lapok lefagynak: néhány KB marad belőlük, és kattintásra visszatérnek. A teljes út: [docs/TERV.md](docs/TERV.md).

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
Linuxon X11 alatt szükséges a `libxkbcommon-x11-0` csomag, a hanghoz pedig a `libasound2`.

## Fordítás

Rust 1.90 vagy újabb kell hozzá, továbbá NASM (az AV1-dekóderhez), Linuxon a `libasound2-dev` csomag is.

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

A `--freeze-after 60` ennyi másodperc után fagyasztja le a háttérben lévő lapokat (alapból 600).

A `--console` kiírja, amit az oldal szkriptjei üzennek, a `--no-js` szkriptek nélkül nyitja meg az oldalt.

A `--bench-tabs` a memóriát méri, minden folyamattal együtt; az `--isolate` kapcsolóval minden lap külön folyamat, és nem
osztoznak semmin, így látszik a különbség.

```bash
fastshark --self-test
```

Ez a webhelyek közti falakat próbálja: összeomlaszt egy webhelyet, és megpróbál kitörni egy másikból.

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
| `crates/engine/src/media` | videó és hang: fájlolvasók, dekódolás, lejátszó, hangkeverő |
| `crates/engine/src/script` | a szkriptek és az oldal kapcsolata: DOM, események, időzítők, `fetch`, tárolók |
| `crates/js` | **JavaScript-motor**: elemző, bájtkód-fordító, értelmező, szemétgyűjtő, beépített objektumok, reguláris kifejezések |
| `crates/shell/src/app.rs`, `chrome.rs`, `tab.rs` | ablak, lapok, címsor |
| `crates/shell/src/menu.rs`, `picker.rs` | jobb gombos menü, fájlválasztó |
| `crates/shell/src/freeze.rs` | a régóta nem nézett lapok lefagyasztása |
| `crates/shell/src/sites.rs` | a webhelyek folyamatainak indítása, felügyelete és **kéréseik ellenőrzése** |
| `crates/shell/src/site.rs` | egy webhely folyamata: oldalak, szkriptek, rajzolás |
| `crates/shell/src/proto.rs`, `wire.rs`, `shared.rs` | a kettő közti üzenetek és a közös kép |
| `crates/shell/src/sound.rs` | a hang útja a webhely folyamatából a hangszóróig |
| `crates/shell/src/os` | ami rendszerenként más: korlátozott folyamat, közös memória |
| `crates/shell/src/headless.rs` | képernyőkép, mérés, önellenőrzés |
