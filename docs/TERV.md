# Fastshark – terv

## Cél

Önálló böngészőmotor Rustban, amely sokkal kevesebb memóriával és processzoridővel jelenít meg oldalakat, mint a
Chromium, stabil, és Windowson, macOS-en és Linuxon is fut.

## Az alapötlet: közös webhelytár

> „20 YouTube-oldal azonos adatai egy helyen vannak, és a lapok csak elkérik.”

Az ötlet jó, ez a motor alapja. Egy dologra kell figyelni: **mi az, ami tényleg azonos**.

| Megosztható | Nem osztható meg |
| --- | --- |
| stíluslapok (feldolgozva) | a futó JavaScript állapota (változók, objektumok) |
| képek, betűk, ikonok | az, amit a szkript a lapon átírt |
| szkriptek lefordított kódja | görgetés, űrlapok tartalma, videó pufferei |
| maga az oldal és az elrendezése, amíg nem változik | |

A mai webalkalmazásoknál a jobb oldali oszlop is nagy, ezért a megosztás önmagában nem elég. Ezt egészítik ki:

1. **Azonosság tartalom alapján.** Ha egy lap újra letölt valamit, és a bájtok megegyeznek a már memóriában
   lévővel, a meglévő példány marad. Az egyszerre induló azonos kérésekből egy letöltés lesz.
2. **A lapok a tulajdonosok.** A tár csak gyenge hivatkozást tart: az utolsó lap bezárásakor azonnal felszabadul minden.
3. **Webhelyenként elválasztva.** Két különböző webhely sosem osztozik. Különben egy oldal az időzítésből
   megtudhatná, hol jártál korábban. Ugyanezért nem oszt meg a Chromium sem mindent mindenkivel.
4. **A kép tömörítve marad.** Csak a látható képek vannak kibontva, a megjelenített méretben, összesen legfeljebb 64 MB-on.
5. **A háttérlap alszik.** 30 másodperc után eldobja az elrendezését; visszaváltáskor újraszámoljuk.
6. **Nincs felesleges másolat.** Az oldal közvetlenül az ablak pufferébe rajzolódik, rétegek és GPU-folyamat nélkül.
   Ha nem történik semmi, a program alszik.

### Mérés (3. lépés)

Egy valódi, kb. 330 kB-os HTML-ű oldal helyi másolata webbetűkkel, 1280 × 800, Linux:

| | 1 lap | 20 azonos lap | 20 különböző lap, egy webhely |
| --- | ---: | ---: | ---: |
| Fastshark, közös tárral | 37 MB | **36 MB** | **104 MB** |
| Fastshark, megosztás nélkül | 37 MB | 210 MB | nem mértük |
| Chromium, JavaScript kikapcsolva | 357 MB | 1322 MB | nem mértük |

Egy lap az 1. lépésben 25, a 2.-ban 33 MB volt: a növekedés a kicsomagolt webbetűk, az ikonok és a HTTP/2 ára.

A Chromium száma nem teljesen igazságos: abban benne van a JavaScript-motor, a videó, a homokozó és sok minden más,
ami itt még hiányzik. A Fastshark száma nőni fog; a cél, hogy a különbség nagy része megmaradjon.

## Mi saját, és mi nem

**Saját:** HTML- és CSS-elemző, stílusszámítás, elrendezés, rajzolás, JavaScript-motor, videólejátszó, közös tár, felület.

**Kész könyvtár:** titkosítás (rustls, aws-lc), HTTP/1.1 és HTTP/2 (reqwest), HTTP/3 (quinn, h3), írásirány (unicode-bidi), ablak (winit), betűk alakítása (swash) és kicsomagolása (wuff),
képformátumok (image), a tömörített videó és hang kibontása (rusty_h264, rusty_vp9, rusty_aac, opus-pure), hangeszköz (cpal), SVG-rajzolás (resvg), a kis memóriadarabok kiosztása (mimalloc), a szkriptfordító utolsó lépése (cranelift: a mi köztes kódunkból a processzor utasításai), nyilvános végződések listája (psl). Ezek egyike sem böngészőmotor. A titkosítást sajátként megírni veszélyes volna.

## Lépések

Minden lépés végén használható program van. Akkor kész egy lépés, ha a feltétele teljesül, mindhárom rendszeren.

### 1. Alap – kész
HTML, CSS (változók, `calc()`, médialekérdezések, rétegek), blokk-, sor-, flex- és táblázatos elrendezés, képek,
lapok, közös tár, képernyőkép- és mérőmód, automatikus build.

### 2. Látvány – kész
Webbetűk (`@font-face`, WOFF2), SVG, rács, `float`, háttérképek, átmenetek, árnyék, szűrők, `transform`, maszkok, ragadós
fejlécek, belső görgetés, `:hover`, gépelés űrlapmezőbe és a kereső jellegű (GET) űrlapok elküldése.
**Feltétel:** 10 kiválasztott oldal képernyőképe JavaScript nélkül 3%-on belül egyezik a Chromiuméval. **Teljesül:**

| Oldal | Eltérő képpont |
| --- | ---: |
| hex.pm | 0,3% |
| rubygems.org, packagist.org, nodejs.org/api/fs.html | 0,9% |
| pub.dev | 1,2% |
| cpan.org, nodejs.org | 1,5% |
| hackage.haskell.org/package/base | 1,7% |
| vikingo.hu | 1,9% |
| nodejs.org/en/about | 3,0% |

Az első képernyőt mérjük (1100 × 900). Az a képpont számít eltérőnek, amelynek a fényessége több mint 48 egységgel
(a 255-ből) más. A lista szándékosan JavaScript nélkül is működő oldalakból áll.

### 3. Használható böngésző – kész
Sütik (webhelyenként elválasztva), POST-űrlapok, lemezes gyorsítótár, HTTP/2, letöltés, könyvjelzők, keresés az oldalon,
szövegkijelölés, jobbról balra írás.
**Feltétel:** be lehet jelentkezni egy JavaScript nélküli oldalra, és a napi olvasás kényelmes. **Teljesül:** egy
próbaoldalon a bejelentkezés működik, és újraindítás után is megmarad (automata teszt: `crates/engine/tests/http.rs`).

- **Sütik:** minden süti ahhoz a webhelyhez tartozik, amelyik a címsorban van. Egy beágyazott szolgáltatás a másik
  webhelyen nem látja, amit itt beállított, így nem tudja követni a felhasználót.
- **Űrlapok:** az elküldött űrlap válasza sosem osztott. A „vissza” nem küldi el újra, a frissítés előtte kérdez.
- **Gyorsítótár:** legfeljebb 250 MB, ez is webhelyenként elválasztva.
- **Adatok helye:** Windowson `%LOCALAPPDATA%\Fastshark`, máshová a `--profile` kapcsolóval tehető. A sütik nincsenek
  titkosítva, csak a felhasználói fiók védi őket.
- **Jobbról balra írás:** a `tests/pages/rtl.html` 0,8%-ban tér el a Chromiumtól.

### 4. JavaScript – kész
Futtatómotor, DOM-műveletek, események, időzítők, `fetch`, változás utáni részleges újraszámolás. A lefordított kód a
közös tárban van.
**Döntés: saját motor**, külső JavaScript-motor (V8, SpiderMonkey, QuickJS) nélkül. Így a böngésző a megjelenítéstől a
szkriptekig önálló, és a lefordított, változatlan kódot az egy webhelyhez tartozó lapok közvetlenül megoszthatják. Az
ára: több munka, és eleinte lassabb és hiányosabb, mint egy kész motor.
**Feltétel:** egyszerűbb interaktív oldalak működnek. **Teljesül:** a `tests/pages/interactive.html` minden része
(teendőlista, lapok, menü, saját ablak, szűrő) működik egérrel és billentyűzettel, és ennél nagyobb dolgok is:

- **Könyvtárak:** a jQuery, React, Vue, Alpine, Bootstrap és D3 próbaoldalai ugyanazt a dokumentumot adják, mint a
  Chromiumban, néhány jelentéktelen eltéréssel (például a `style` attribútum írásmódja).
- **Valódi oldalak:** a crates.io JavaScript nélkül üres; most teljes egészében megjelenik. A nodejs.org, a vikingo.hu,
  a packagist.org és a hex.pm szkriptjei is lefutnak.
- **Ellenőrzés:** a `crates/engine/tests/scripts` mappa próbái a Chromium válaszaival vannak összevetve.
- **Külön szál:** minden szkriptes lap szkriptje saját szálon fut. Egy lefagyott szkript mellett az oldal görgethető, a
  lapok válthatók és bezárhatók; 10 másodperc után a szkript leáll.
- **Részleges újraszámolás:** 3000 soros listában egy sor módosítása 20 helyett 5 ezredmásodperc.
- **Biztonság:** egy szkript más webhely válaszát csak annak engedélyével látja (CORS), a védett sütiket nem éri el,
  helyi fájlt nem olvas, és kattintás nélkül nem nyithat új lapot.

| Memória, 1280 × 800, Linux | 1 lap | 20 azonos lap |
| --- | ---: | ---: |
| Interaktív próbaoldal, Fastshark | 24 MB | **71 MB** |
| Ugyanaz, Chromium | 296 MB | 578 MB |
| React fejlesztői változata, Fastshark | 40 MB | **132 MB** |
| Ugyanaz, megosztás nélkül | 40 MB | 332 MB |
| Ugyanaz, Chromium | 308 MB | 680 MB |

A Chromium száma itt sem teljesen igazságos (lásd fent). A sebességben ő nyer: a saját értelmező a Node gépi kódra fordítás nélküli
módjánál is 2–9-szer lassabb. Ez a hétköznapi oldalakon alig látszik, a nagy alkalmazásokon igen; gyorsítása folyamatos feladat.

### 5. Elszigetelés és stabilitás – kész
Webhelyenként külön folyamat korlátozott jogokkal, így egy hibás oldal nem viszi magával a böngészőt. Az egy webhelyhez
tartozó lapok egy folyamatban vannak, tehát a közös tár megmarad.
**Feltétel:** egy szándékosan összeomlasztott lap mellett a többi zavartalanul fut. **Teljesül**, valódi Windowson is.

```
           ablak, hálózat, sütik, tárolók, letöltések            (a böngésző folyamata)
              │ kérés ↑ ↓ válasz            │ közös memória: a kész kép
   ┌──────────┴──────────┐       ┌──────────┴──────────┐
   │ https://bank.hu     │       │ https://youtube.com │        (webhelyenként egy folyamat)
   │ 1 lap               │       │ 20 lap, közös tár   │
   └─────────────────────┘       └─────────────────────┘
```

- **Mi hol fut:** a HTML, a CSS, a képek, a betűk és a szkriptek feldolgozása mind a webhely folyamatában történik. A
  böngésző folyamata csak kész képpontokat és rövid üzeneteket kap.
- **Mit nem tehet egy webhely folyamata (Windows):** AppContainer nevű zárt környezetben fut, minden folyamat a sajátjában.
  Nem ér el fájlt (a rendszer közös fájljain, például a betűkön kívül), hálózatot, vágólapot és más folyamatot, nem indíthat programot.
  Menet közben készített gépi kódot csak az a szál tehet futtathatóvá, amelyik ezt külön kéri; a szkriptfordító egyetlen
  pillanatra kéri. A memória soha nem írható és futtatható egyszerre. Ha a böngésző leáll, ő is leáll.
- **A böngésző nem hisz neki.** Hogy melyik webhelyé, azt az indításkor a böngésző dönti el, és minden kérést ehhez mér:
  más webhely sütijét, tárolóját nem kapja meg, más nevében nem kérhet, hamis címet nem írhat a címsorba. Az üzenetek
  olvasóját 200 000 hibás üzenet próbálja minden tesztfutáskor.
- **Összeomlás:** csak annak a webhelynek a lapjai állnak le; ott egy „Újratöltés” gomb jelenik meg.
- **Lefagyás:** ha egy oldal 8 másodpercig nem válaszol, a böngésző felajánlja a leállítását.
- **Ellenőrzés:** `fastshark --self-test`. Összeomlaszt egy webhelyet, közben egy másikban kattint, majd az egyik
  folyamatból megpróbál kitörni. A GitHub ezt minden feltöltéskor lefuttatja egy valódi Windowson.
- **Hiányzik még Windowson:** a rendszermag grafikus részének (win32k) teljes letiltása. Ehhez az oldalak folyamatának külön
  programfájl kellene, amely az ablakkezelőt be sem tölti.
- **macOS és Linux:** a külön folyamat ott is megvan, de a rendszer oldali korlátozás még hiányzik.

A külön folyamatok ára kicsi, mert egy webhely lapjai továbbra is osztoznak:

| Memória, minden folyamattal, 1280 × 800, Linux | 1 lap | több lap |
| --- | ---: | ---: |
| Interaktív próbaoldal, 20 azonos lap (a 4. lépésben 24 és 71 MB volt) | 28 MB | **75 MB** |
| React fejlesztői változata, 20 azonos lap (40 és 132 MB volt) | 45 MB | **148 MB** |
| Öt különböző webhely: crates.io, nodejs.org, vikingo.hu, packagist.org, hex.pm | 70 MB | **288 MB** |
| Ugyanaz az öt webhely, Chromium | 293 MB | 545 MB |

### 6. Webalkalmazások – kész
Shadow DOM, egyedi elemek, Canvas, munkaszálak, IndexedDB, WebSocket, animációk.
**Feltétel:** a YouTube kezdőlapja betöltődik és kereshető. **Teljesül:** a valódi oldalon a gépelés közbeni javaslatok,
a keresés, a találatok képei és a görgetés is működik. Videót lejátszani csak a 7. lépés után lehet.

- **Shadow DOM és egyedi elemek:** árnyékfák, helyek (`slot`), a rájuk vonatkozó stílusszabályok és események.
- **Rajzvászon:** a teljes 2D-s felület (utak, színátmenetek, minták, árnyék, keverési módok, szöveg, képpontok
  olvasása), `OffscreenCanvas` és `ImageBitmap`. Más webhely képe után a vászon nem olvasható vissza.
- **Mozgás:** `@keyframes`, `transition` és `element.animate()`. Ami nem látszik, arra másodpercenként csak négyszer
  számol, a háttérlapon egyszer, így egy görgetéssel elhagyott pörgő jelző szinte nem fogyaszt.
- **Munkaszálak:** `Worker` (modulként is), portok, `BroadcastChannel`. A szálak bájtokká alakított másolatokat küldenek.
- **IndexedDB:** a kulcsok a memóriában, a 64 bájtnál nagyobb értékek a lemezen vannak. Minden véglegesített módosítás
  ellenőrző összeggel kerül a fájl végére, ezért egy félbeszakadt írás csak saját magát viszi el. Webhelyenként
  legfeljebb 1 GB. A fájlokat a böngésző folyamata kezeli, és csak a saját webhely adatbázisát adja oda.
- **WebSocket:** a kapcsolatot szintén a böngésző folyamata tartja; ha a webhely folyamata leáll, a vonal is bomlik.
- **Függvények fordítása az első híváskor:** a YouTube 10 MB-os szkriptjének nagy része sosem fut le. Ez önmagában
  302 MB-ról 158 MB-ra vitte le a szkriptjét egymagában betöltő oldalt.
- **Ellenőrzés:** az új `shadow`, `canvas`, `motion` és `threads` próba minden sora egyezik a Chromium válaszával.

| A YouTube kezdőlapja, 1280 × 800, Linux, minden folyamattal | 1 lap | 5 lap |
| --- | ---: | ---: |
| Fastshark | 278 MB | **664 MB** |
| Chromium | 481 MB | 1017 MB |

Az első lap ára nagyrészt a YouTube szkriptje és stíluslapja; ezek közösek, ezért minden további lap kb. 95 MB
(a Chromiumban 135 MB). Itt az eddigieknél kisebb az arány, mert a futó szkript állapota nem osztható meg (lásd az elején
a táblázatot). A Chromium betöltésben gyorsabb: ugyanabból a helyi
másolatból nála 1,1, nálunk 3,2 másodperc után jelenik meg a kezdőlap tartalma.

### 7. Videó és hang – működik, a valódi YouTube-videó próbája hátravan
H.264, VP9, AAC és Opus; `<video>`, `<audio>`, darabonként érkező film (`MediaSource`), vezérlősáv, teljes képernyő.
**Feltétel:** egy YouTube-videó akadozás nélkül végigmegy. **Félig teljesül:** a YouTube nyilvános lejátszóprogramja egy
saját próbafilmet elejétől a végéig, 1200 képből egyet sem kihagyva lejátszik, hanggal, tekeréssel és teljes
képernyővel. A valódi videóoldalt a fejlesztő gépről nem lehet megnyitni, mert a YouTube ott robotellenőrzést kér; ezt
egy hétköznapi gépen kell kipróbálni.

- **Mi saját benne:** az MP4- és WebM-olvasó, a pufferelés, az óra, a hangkeverő, a gyorsított lejátszás (a hangmagasság
  megtartásával), a színek átalakítása és a rajzolás. A tömörített kép és hang kibontása kész, tiszta Rust könyvtár.
- **Külön szálak:** a dekódolás, a megjelenítés és a hang nem vár a lap szkriptjére, ezért egy elfoglalt oldalon sem akad.
- **A hang az óra:** a kép ahhoz igazodik, ami éppen a hangszóróban szól. Mérve: 8–20 ezredmásodperc az eltérés.
- **Biztonság:** a hangeszközt csak a böngésző folyamata nyitja meg. A webhely egy közös memóriába ír, amelyből bármi
  álljon is benne, csak hang lehet. A teljes képernyőhöz friss kattintás kell, és felirat jelzi, melyik oldal kérte.
- **Hang csak kattintás után:** egy magától induló film csak elnémítva szólalhat meg.
- **Memória:** a már látott rész fél perc után elengedhető, a képek memóriája körbejár.
- **Csak a változás rajzolódik újra.** Két elrendezés közös részei ugyanazok az objektumok, így a különbség olcsón
  megtalálható. Ez nem csak a videón segít. Egy teszt véletlen módosítások után képpontonként összeveti a teljes rajzzal.
- **Ellenőrzés:** a `media` próba minden sora egyezik a Chromium válaszával; a Shaka, a dash.js és a hls.js lejátszó is
  végigviszi a próbafilmeket.

| Lejátszás, 1180 × 800-as ablak, Linux, minden folyamattal | Fastshark | Chromium |
| --- | ---: | ---: |
| 1080p, 30 kép/s, VP9: memória | **106 MB** | 531 MB |
| ugyanaz: egy processzormag terhelése | 52% | 49% |
| 1080p, 60 kép/s, VP9: memória | **108 MB** | 530 MB |
| ugyanaz: egy processzormag terhelése | 94% | 74% |
| A YouTube lejátszója, 720p: memória | **144 MB** | 554 MB |
| ugyanaz: terhelés rejtett / folyamatosan látható vezérlőkkel | 22% / 69% | 17% / 26% |

Kihagyott kép egyik mérésben sem volt. Itt a Chromium is processzorral dekódolt; ahol a videokártya segíti, ott nála
kisebb a terhelés.

## Folytatás

A 7. lépés után a hiányokat pótoljuk, egyszerre mindig csak egy lépést. A sorrend: teljesítmény (8.), JavaScript
(9.), videó (10–12.), CSS (13–14.), végül a hétköznapi használat (15–16.). Egy lépés akkor kezdődik, ha az előző kész és
kiadható program van belőle. Ha közben kiderül, hogy a valódi YouTube-videó nem megy, annak a javítása megelőz mindent.

**Kiindulás.** A `tests/pages/felmeres.html` ugyanazt kérdezi meg a Fastsharktól és a Chromiumtól
(`fastshark --console --wait 1 --screenshot ki.png tests/pages/felmeres.html`). Ezen mérjük a haladást:

| A 0.7.0 állapota | Fastshark | Chromium |
| --- | ---: | ---: |
| CSS-tulajdonság, amelyet a `CSS.supports` ismer (a mi válaszunk néha tévesen „nem”) | 273 | 716 |
| újabb nyelvi elemek a próbában | 16 | 19 |
| számolós JavaScript-próbák a gépi kód nélkül futó Chromiumhoz képest | 3–8-szor lassabb | 1 |
| 70 kB-os szöveg átnézése `matchAll`-lal | 1020 ms | 0,8 ms |
| 500 bekezdés között 60 módosítás, mindegyik után mérés | 62 ms | 16 ms |

### 8. Teljesítmény ✔ (0.8.0 és 0.9.0), a cél egy része átkerült
A cél a Chromium sebessége volt, a kis memória megtartásával.

- **Saját szkriptfordító:** a sokat futó függvényekből külön szálon gépi kód készül. A webhelyek folyamata csak ehhez kap engedélyt.
- **Kétnemzedékes szemétgyűjtő:** a friss objektumokat külön, gyakran és gyorsan nézi át.
- **Oldal:** a stílusok és az elrendezés részleges újraszámolása, megmaradó dobozok és szavak, gyors szelektorkeresés, a szkriptek
  letöltése már a stíluslapok alatt.
- **Rajzolás:** több szálon, sávokban (nagy oldalon 2–3-szor gyorsabb), és csak az, ami változott.

| Mérés (Linux, ugyanaz a gép) | 0.7.0 | 0.8.0 | 0.9.0 | Chromium |
| --- | ---: | ---: | ---: | ---: |
| 21 számolós JavaScript-próba, mértani átlag | 113 ms | 9,6 ms | **8,0 ms** | 2,6 ms (gépi kód nélkül 15,5 ms) |
| YouTube kezdőlapja: a tartalom megjelenik | 4,1 s | 1,2–1,3 s | **1,2–1,3 s** | 0,7–0,8 s |
| `sebesseg.html`: 13 oldalműveleti próba, mértani átlag | – | 47 ms | **44 ms** | 30 ms |
| YouTube-lejátszó látható vezérlőkkel, processzor | – | 69% | **42%** | 26% |
| YouTube kezdőlapja, 1 lap, memória | 296–314 MB | 265 MB | **252 MB** | |
| 20 egyszerű lap, egy webhely | 23–24 MB | 23 MB | 25 MB | |

**A feltétel nem teljesült:** a Chromiumnál a számolós JavaScript kb. 3-szor, a YouTube betöltése kb. 1,6-szor, az oldalműveletek kb.
1,4-szer lassabbak. Egyetlen nagy szűk keresztmetszet nincs már, a hátrány sok kis dologból áll össze, ezért a gyorsítás a 9. lépésben
folytatódik, a nyelvi javításokkal együtt. Az egyszerű lapok memóriája 2 MB-tal nőtt.

**Kipróbálva és elvetve,** mert nem segített: mérésből tanuló fordítás (6–12%-kal lassabb lett), és a szkriptek előre fordítása külön
szálon (1%-ért 28 MB).

### 8/b. Két kérés a lapokhoz ✔ (0.9.0)
- **Memória a fülön:** ha az egér 2 másodpercig egy fülön áll, alatta megjelenik, mennyi memóriát fogyaszt az oldal; másodpercenként
  frissül. Egy webhely lapjai egy folyamatban vannak, ilyenkor a közös memóriát és a lapok számát írja ki.
- **Lefagyasztás:** a 10 perce háttérben lévő lap folyamata bezárul, a memóriája felszabadul (`freeze.rs`). A helyén néhány KB marad: a címe,
  egy 10%-os minőségű AVIF kép, a görgetés helye (a belső dobozoké is), az űrlapok tartalma és a videók helye. YouTube-videónál a hely a
  cím végére kerül (`t=…s`). Visszatéréskor a kép látszik, középen zöld körben egy nyíl; ha az egér a nyílra mutat, vagy bárhová
  kattintanak, az oldal újratölt, és minden visszakerül a helyére.
- **Nem fagy le,** ahol éppen szól valami, ahol kérdés vár válaszra, és ahol az oldal maga kéri, hogy ne zárják be (`beforeunload`).
- **Nem menti:** a jelszót, a bankkártya mezőit és a feltöltendő fájlt. A kép és az adatok csak a memóriában vannak, lemezre nem kerülnek.
- **Biztonság:** a képet a böngésző saját maga tömöríti nyers képpontokból, így idegen AVIF-fájlt sosem bont ki; a mentett adatot csak ugyanaz
  az eredet kapja vissza.
- A várakozás a `--freeze-after MP` kapcsolóval állítható.

### 9. JavaScript és webes felületek ✔ (0.10.0)
- **Nyelv:** `using`, `Array.fromAsync`, `RegExp.escape`, átméretezhető `ArrayBuffer`, bájtok base64 alakja, `import … with`, `Atomics`.
- **Oldal:** élő listák, `<iframe>` (a másik webhelyé külön folyamatban), a kijelölés láthatósága, `EventSource`, az űrlapok
  ellenőrzése, a stíluslapok szabályainak olvasása, `CompressionStream`, `navigator.userActivation`, service worker.
- **Kész:** élő listák; a válaszok darabonként érkeznek a hálózattól a lapig (`net.rs` `Flow`, `sites.rs` `Current`): ha az oldal nem
  olvassa, a kiszolgáló vár, ha megszakítja, a kapcsolat is megszűnik. A szabvány szerinti `ReadableStream`, `WritableStream`,
  `TransformStream`, `fetch` (`Headers`, `Request`, `Response`, átirányítás, `Referer`, a más webhelyektől kapott engedélyek
  megjegyzése), `XMLHttpRequest`, `EventSource`, `CompressionStream`, `navigator.userActivation`. A stíluslapok szabályai
  olvashatók és módosíthatók (`CSSRule` és társai, `MediaList`), az űrlapok minden szabálya ellenőrzött (`ValidityState`).
- **`<iframe>`:** az azonos eredetű keret ugyanabban a folyamatban, de külön „világban” él; minden más keret saját folyamatot és
  a körülvevő webhelyhez kötött, külön sütiket és tárolót kap. A képet a böngésző rakja össze.
- **Kijelölés:** a szkript látja és módosíthatja (`Selection`, `Range`), a vágólap `copy`/`cut` eseményeivel együtt.
- **XML:** saját olvasó és író, névterek, `DOMParser`, `XMLSerializer`; az XHTML-, SVG- és XML-oldalak valódi XML-ként nyílnak meg.
- **Service worker** (`services.rs`): a webhely folyamatában, saját szálon fut, és 20 tétlen másodperc után leáll. A böngésző csak
  akkor kérdezi meg, ha a webhely valóban telepített ilyet. A `caches` tároló a saját adatbázisunkra épül.
- **`crypto.subtle`** (`crypto.rs`): az összes szabványos művelet. Maguk a titkosítások abból a könyvtárból jönnek, amely a
  kapcsolatokat is védi (`aws-lc`): saját titkosítót írni veszélyes volna.
- **`WebAssembly`** (`crates/js/src/wasm`): saját beolvasó, ellenőrző, futtató és gépikód-készítő (a JavaScriptéhez hasonlóan a
  Cranelift háttérre). Egy függvény csak az első hívásakor fordul le, a várhatóan következőket háttérszálak készítik; a modult és a
  kódját egy webhely összes lapja és szála közösen használja. A memória határát a processzor őrzi, ezért futás közben nem kell
  ellenőrizni. Hiányzik: a szemétgyűjtött típusok (WasmGC), a közös memóriájú szálak és a JSPI.
- **WebGL** külön döntés: a videókártya nélkül lassú volna, a hardveres dekódolás folyamatára épülhet.

**Mérés:** `test262` (a hivatalos tesztcsomag; a javaslatok nélkül 48 326 teszt), így futtatható:
`cargo run --profile fast -p fastshark-js --example test262 -- MAPPA [névrészlet…]`.

| | átmegy |
| --- | ---: |
| 0.9.0 | 74,1% |
| elemzési hibák, reguláris kifejezések, teljes Unicode 17 | 80,4% |
| a hiányzó nyelvi elemek és beépített függvények | **99,99%** (48 323 teszt) |

Ami közben bekerült: közvetlen `eval`, `with`, `using`, átméretezhető és közös memóriájú `ArrayBuffer` az `Atomics` függvényeivel,
bájtok base64 alakja, az iterátorok és halmazok segédfüggvényei, `Temporal`, JSON-modulok, több „világ” (realm, az `<iframe>` alapja)
és a szigorú kód farokhívásai. A `Temporal` felülete saját; a naptárak és időzónák számításai a `temporal_rs` könyvtárból valók
(ilyet használ a V8 is, JavaScript-motor nincs benne).

A tesztek két valódi hibát is találtak, mindkettő weboldalakon is előjöhetett: a gépi kód eredménye a motor leállásakor kétszer
szabadult fel (összeomlás lap bezárásakor), és egy hiányzó globális változó „hiányzó” maradt, ha később kapott értéket.

**Webes felületek mérése:** a böngészőgyártók közös tesztcsomagjával (web-platform-tests), a saját kiszolgálóját elindítva:
`cargo run --profile fast -p fastshark-engine --example wpt -- CÍM…`. A maradék nagy része iframe-et, `WebAssembly`-t vagy a tesztekhez
tartozó tanúsítványt kér.

| Mappa | átmegy |
| --- | ---: |
| `streams` | 1309 / 1448 |
| `fetch/api` | 2054 / 2268 |
| `xhr` és `eventsource` | 1251 / 1495 |
| `html/semantics/forms/constraints` | 903 / 920 |
| `dom/ranges` | 37 988 / 37 998 |
| `selection` | 33 682 / 33 913 |
| `dom/nodes` | 12 572 / 13 939 (a többség elfogadás előtti javaslat) |
| `service-workers/cache-storage` | 88 / 93 |
| `WebCryptoAPI` (javaslatok nélkül) | 99% |
| `wasm/core` | 186 587 / 188 426 (a hiány mind WasmGC) |
| `wasm/jsapi` és `webapi` (javaslatokkal) | 1398 / 1575 |

**Feltétel:** a hivatalos nyelvi tesztcsomag (test262) elfogadott szabványra vonatkozó részének legalább 99,9%-a átmegy, és egy másik webhelyről
beágyazott videólejátszó működik.

### 9/b. Második teljesítménykör – 0.11

Csak sebesség és memória. Cél: a sebesség legalább a Chromiumé, a memória jóval alatta.

Eddig kész (gyors fejlesztői fordítás, 2560×1440-es ablak; a gép zajos, az arány számít):

| | 0.9.2 | most | Chromium |
|---|---|---|---|
| menü kinyitása kattintásra | 31–39 ms | 4–6 ms | 4–5 ms |
| egy görgetés a YouTube csatornaoldalán | 31–49 ms | 18–24 ms | 14–19 ms |
| az ablak teljes rajzolása, YouTube kezdőlap | 14,3 ms | 5,5 ms | – |
| `Map` gyorsítótárként (100 000 csere) | 4438 ms | 60 ms | 11 ms |
| YouTube kezdőlap memóriája, 1 fül | – | 243 MB | 388 MB |
| 5 YouTube-fül | – | 595 MB | 1012 MB |
| 20 egyszerű fül | – | 125 MB | 618 MB |

- [x] Csak a változott részek rajzolása, a görgetés a kép eltolásával, készenléti szálak, a betűképek külön zárral.
- [x] Stílus: egy menetben, előszűrt szabályokkal.
- [x] A legutóbb használt függvények előre fordítása más szálon.
- [x] `Map`/`Set`: a törölt helyek eltűnnek; megszűnt egy végtelen keresés, amely miatt a YouTube lejátszója néha el sem indult.
- [x] Új metódusnevek nem érvénytelenítik az összes megjegyzett örökölt helyet; gyors út a `for…in` (1600 → 232 ns),
  `instanceof`, `typeof`, `apply`, `Object.assign`, `defineProperty`, `replace` és `slice.call(arguments)` műveleteknek.
- [x] Betöltés közben ötször magasabb a gépi kód küszöbe: abban a szakaszban többe került, mint amennyit hozott.
- [x] A YouTube betöltésének teljes processzorideje kb. 20%-kal kisebb, mint a 0.9.2-ben.
- [ ] **A cél itt még nem teljesült:** a YouTube kezdőlapja 1,7 s alatt áll össze, a Chromiumban 0,95 s alatt. Az idő sok ezer,
  egyszer futó függvényen oszlik el. A következő lépések, várható haszon szerint:
  1. regiszteres utasításkészlet a mostani veremgép helyett (egy üres ciklus köre 58 ns, a V8 értelmezőjében 13),
  2. beépített függvények olcsóbb hívása (`hasOwnProperty`: 120 ns, a V8-ban 24),
  3. a belső függvények ne legyenek újra átolvasva az első futáskor,
  4. süti, tárhely, adatbázis és kérésindítás várakozás nélkül (most betöltésenként kb. 70 ms).
- [ ] WebAssembly: gyors első fordítási fokozat a nagyon nagy programoknak (az esbuild 14 MB-ja 3,1 s, a Chromiumban 0,25 s).

Kipróbálva, elvetve: profilvezérelt fordítás (PGO, 1–2%), nagyobb küszöb a szemétgyűjtésnek (0%).

### 9/c. A 0.9.2 kipróbálása után jelzett hibák – 0.11.1

- A rendes formátumú YouTube-videó pontosan 42 másodpercnél hibát ad. A valódi lejátszó helyi filmmel 66 másodpercig hiba
  nélkül ment, tehát valószínűleg a szerver nem ad tovább: a lap ellenőrző szkriptjét kell megnézni.
- A Steam oldala hosszú lefelé görgetésnél összeomlik. Egy helyi másolaton nem (280 MB, a Chromium 1106 MB); az összeomlás
  lapja és a profil `osszeomlas.txt` fájlja most már megmondja az okot.
- Lassú a válasz a kattintásra (például a YouTube fogaskereke).
- A 0.11.0 kipróbálása után: a YouTube videóoldalán a videón kívül semmi sem jelenik meg, a Reddit üres, a videó 43
  másodpercnél hibát ad. Mérve: a videóoldal szkriptszála 12 másodpercig folyamatosan számol, addig csak a szürke váz
  látszik (a 0.9.2-ben is); az ajánlók kérése 12,5 másodpercnél megy ki. A kezdőlapon ez nem látszik, ezért ezután a
  videóoldalt is mérni kell.
- **Kész:** a videóoldal azért maradt örökre a váznál, mert a YouTube egy üres keretből vett `replaceState` függvénnyel írja
  át a saját címét, ha a videó azonosítója után még van valami (`&pp=`, `&t=`). Ez nálunk kivételt dobott. Most már az
  objektum világa számít, nem a függvényé (`Vm::counterpart`).
- **Kész:** a promise-ok nem futnak a még dolgozó szkript közben (például `focus()` után).
- **Kész:** a Reddit hírfolyama üres volt, mert a `<?…>` jelölő tartalmát eldobta a HTML-elemző. A Lit könyvtár ezzel
  jelöli a sablonjai helyeit, tehát minden ilyen oldal hibás volt. A `blob:` című szkriptek is működnek.
- Az ikonok nem hiányoznak, csak a lassúság miatt későn jelennek meg.
- A videóoldalon a hívások száma ugyanaz, mint a Chromiumban (4,4 millió), de a leghosszabb feladat 3–5 másodperc a 0,6
  helyett. Gépi kód nélkül a Chromium is csak 1,7 másodpercig futtat szkriptet: az értelmezőt kell gyorsítani.
- Hiányzó webes felületek: a Chromium 159 1108 globális nevéből 643 nálunk nem volt meg. **Kész:** `performance` a
  jelzőkkel, a figyelőkkel és a betöltés adataival, az események mezői az osztályon, `ElementInternals` és `:state()`,
  minden `aria…` tulajdonság, az SVG hosszai, mátrixai, útvonalai és befoglalói, XPath, `visualViewport`, `Notification`
  (mindig elutasítva), `navigator.locks` (egy lapon belül), engedélyek. Az érintőképernyőt már nem ígérjük.
  **Hátravan:** `AudioContext`, WebGL, `trustedTypes`, `document.fonts` tartalma, a letöltött fájlok mérési adatai
  (`resource`), a zárak a lapok között.

### 9/d. Az értelmező átépítése – 0.11.3

- **Kész:** a gyakori utasítások külön kis függvények (`crates/js/src/quick.rs`), amelyek közvetlenül a következőre ugranak,
  így az állapot végig processzorregiszterekben marad. Egy nagy ciklusban a fordító kifogyott belőlük, és minden lépés a
  memóriára várt. A ritka eseteket továbbra is a `Vm::execute` intézi. Az egyszerű ciklusok elérték a V8 értelmezőjét, a
  hívások még kb. másfél-kétszer annyiba kerülnek.
- **Kész:** ami egy híváshoz kell, egymás mellett van (`Linked`), mert egy oldal több tízezer függvénye többnyire csak
  párszor fut, és addig a hívás idejének fele a memóriára várás volt. Ez a ritkán futó kódot kétszeresére gyorsította.
- **Kész:** egy változás után csak azoknak a leszármazottaknak számítjuk újra a stílusát, akiket a szabály megnevez
  (`Cause`), és a közös stílusok megmaradnak a következő körre (`Known`). A YouTube videóoldalán 102 ezer helyett 13 ezer
  elem; a Chromium 5,8 ezret számol.
- Mérve, nem segít: kisebb utasítások és objektumok, ritkább szemétgyűjtés, mérésekhez igazított fordítás (3%).
- A Chromium ugyanezen az oldalon szemétgyűjtésre 0,05, függvények fordítására 0,34, stílusra 0,2 másodpercet költ; nálunk
  az első kettő kb. 0,6–0,6. **Hátravan:** ezek, a hívások, az objektumok készítése, és egy olcsó első gépi kód.

### 9/e. Összehasonlító mérés: Fastshark, Chromium, Firefox

Processzoridő ezredmásodpercben az oldal fő szálán, 12–13 másodperc alatt, a YouTube videóoldala, a Twitch és a Steam
kezdőlapjának átlaga (két futás; a Reddit ellenőrző lapot adott, ezért kimaradt). A miénk mérésre fordított változat, a
kiadott kb. 15–20%-kal gyorsabb.

| Munka | Fastshark | Chromium | Firefox | Fastshark / Chromium |
|---|---|---|---|---|
| Szkriptek futása, beépített függvényekkel | 4403 | 1049 | 1311 | 4,2 |
| Elrendezés | 527 | 124 | 188 | 4,2 |
| Stílus | 523 | 161 | 118 | 3,3 |
| Szemétgyűjtés | 416 | 75 | 164 | 5,6 |
| Függvények fordítása | 596 | 280 | 221 | 2,1 |
| Gépi kód készítése a fő szálon | 334 | 44 | 97 | 7,5 |
| Minden más szál és folyamat | 6300 | 4500 | 10500 | 1,4 |

Az egész böngésző memóriája 269, 436 és 757 MB, a teljes processzorideje 13,3, 7,1 és 13,9 másodperc.

- **Kész:** a színátmenetek képpontonkénti színkeverése a rajzolás idejének kb. 90%-át vitte a YouTube-on; most előre
  kiszámolt táblából jön.
- Sorban: a JIT-szál (a Twitchen 2,7 másodperc) helyett olcsó első gépi kód, ahogy a V8 (Sparkplug) és a Firefox (Baseline)
  teszi; a méretkérések (`getBoundingClientRect`, `clientWidth`) által kikényszerített stílus és elrendezés; a
  szemétgyűjtés; a függvények fordítása.

### 9/f. A második mérés és a 0.11.3 kipróbálása után – 0.11.4

Ugyanaz a mérés, mint a 9/e-ben, a gyorsítások után (YouTube videóoldal, Twitch, Steam átlaga, ezredmásodperc a fő szálon):

| Munka | 0.11.3 | 0.11.4 eleje | Chromium | arány |
|---|---|---|---|---|
| Szkriptek futása | 4403 | 3678 | 947 | 3,9 |
| Függvények fordítása | 596 | 555 | 267 | 2,1 |
| Elrendezés | 527 | 498 | 112 | 4,4 |
| Stílus | 523 | 474 | 143 | 3,3 |
| Szemétgyűjtés | 416 | 365 | 61 | 6,0 |
| Gépi kód készítése a fő szálon | 334 | 145 | 38 | 3,8 |

A teljes processzoridő a YouTube videóoldalán 15,9 helyett 10,1 másodperc (Chromium: 5,5), a Steam fő szála egy szinten van a
Chromiuméval. A mérés után további kb. 10% jött le a YouTube fő száláról.

- **Kész, sebesség:** olcsó visszahívások a beépített függvényekből, közvetlen utak a gyakori műveleteknek, a nevek a
  szövegekben is megvannak, ötször később készül gépi kód, a takarítás előre kéri a memóriát és csak a megmaradó
  objektumokat méri, az elemző 23%-kal gyorsabb, új stíluslapnál csak az érintett elemek stílusa számolódik újra.
- **Kész, webkomponensek (Reddit):** a kattintás, a gépelés, a fókusz és a `:hover` átér az árnyékfák határán; a begépelt
  szöveg eseménye eddig nem jutott ki a keresőmezőből. Minden elemnek saját sora van a hívásokból, mint a
  szabványban, így áthelyezéskor senki sem kapja meg kétszer. `<dialog>` teljesen, `commandfor`, `popoverTargetElement`.
- **Kész, elrendezés (YouTube):** függőleges flexboxban a belső margó kimaradt a magasságból, ezért csúsztak egymásra a sorok; a
  „…” betűnként vág; gombok szélessége; `width:100%`-os cella; a `::before` nem számít az elem méretébe; `z-index` a flexbox
  és a rács elemein; `isolation`, `will-change`, `contain`; `mask-composite`; `background-clip` és `-origin`; színátmenetes kitöltés
  az SVG-ben; `font-variation-settings`, `font-stretch`, optikai méret.
- **A YouTube 41 másodperces hibája:** a lejátszó ellenőrző programja (BotGuard) nálunk hiba nélkül lefut, és ugyanakkora választ
  ad, mint a Chromiumban; hiányzó webes felületet nem keres. Más lejátszók leírása szerint a kiszolgáló nagyjából egy perc
  filmet ad annak, akinek a jelét nem fogadja el, aztán leáll. A kiszolgáló a Fastshark nevét nem ismeri (név és
  verzió nélküli, „ismeretlen eszköz”). A `--compat` kapcsolóval (vagy ha a program neve kompat) az azonosítóban a saját név mellett egy
  ismert is szerepel, ahogy a legtöbb böngészőnél; hogy ez elég-e, azt valódi gépen kell kipróbálni.
- **Google Drive:** a H.264-es és AAC-s fájlok lejátszása, a tekerés és a beágyazott lejátszó működik; a hiba okához egy nyilvánosan
  megosztott videó kell.

### 9/g. Az éjszakai kör a 10. és a 15. lépés között – 0.12.0

- **Formátumok (10. lépés):** AV1 a gyors, kézzel írt gépi részekkel (egy 1080p-s kép 9 ms, mint a VP9-nél), 10 bites VP9, HDR (PQ és
  HLG, a Chromiummal egyező színekkel), MP3, AAC, FLAC, WAV, Ogg (Opus, Vorbis, FLAC). A tekerés fél másodperc helyett 10–70 ms.
  A közvetlenül megnyitott film és hangfájl saját lejátszóoldalt kap.
- **Hang (12. lépés):** Web Audio 71 próbával, mind egyezik a Chromiummal; feliratok a `<track>` elemből.
- **CSS I. (13. lépés):** egymásba ágyazott szabályok, `@container`, `:active`, `outline`, `text-shadow`, `cursor`, `mix-blend-mode`,
  `backdrop-filter`, `background-attachment`, egy képként áttetsző dobozok, sima görgetés, a szaggatott és pontozott keretek.
- **CSS II. (14. lépés):** többhasábos szöveg (`columns`, `column-span`, `break-inside`, a sorpárok együtt maradnak), `::placeholder`,
  `accent-color`.
- **Űrlapok (15. lépés):** minden mező úgy néz ki és úgy működik, mint a Chromiumban: lenyíló lista, csúszka, dátum, idő, szín, fájl,
  `<progress>`, `<meter>`; a részeik CSS-ből formázhatók (`::-webkit-slider-thumb` és társai), az `appearance: none` pedig valóban elveszi a
  megszokott kinézetet. A mezőkben egérrel és billentyűzettel is ki lehet jelölni, szavanként lépni és visszavonni.
- **Fájlfeltöltés:** a rendszer saját ablakában választott fájlokat kapja meg az oldal, mappanevek nélkül, egyszerre legfeljebb 400 MB-ot.
  Az ablakot csak friss kattintás vagy billentyű után nyithatja meg.
- **Kezelés:** jobb gombos menü (hivatkozás, kép, szöveg, mező, lap), kép és hivatkozás mentése, lapok húzása, a legutóbbi lapok
  visszaállítása (Ctrl+Shift+T, ha nincs bezárt lap); ezek csak akkor töltődnek be, amikor rájuk lépsz.
- **Javított régi hibák:** a szkriptes oldal első képe után érkező háttérképek és ikonok nem rajzolódtak ki; a `<html>` oldalsó margója
  hiányzott; Ctrl-lal lenyomott billentyűk nem jutottak el az oldalhoz; a videó egy ugyanolyan webhelyű keretben nem frissült.

### 9/h. Valódi oldalak a Chromium mellett – 0.12.1

Nyolc élő oldalt (nodejs.org, pub.dev, crates.io, hex.pm, Packagist, RubyGems, GitLab, NuGet) vetettünk össze képről képre. Ez olcsó és sok
hibát mutat meg, ezért minden kiadás előtt érdemes megismételni.

- **Vue-val készült oldalak:** a figyelők (`IntersectionObserver`, `MutationObserver` és még 40 osztály) nem mondták meg a nevüket
  (`Symbol.toStringTag`), ezért a keretrendszer becsomagolta és elrontotta őket. A GitLab fájllistája emiatt maradt üres.
- **Táblázatok:** a `display: table` nem táblázatos gyerekei közös cellába kerülnek, a táblázaton kívüli cellák pedig saját táblázatot kapnak.
  A NuGet oldala enélkül teljesen üres volt.
- **SVG:** `viewBox` nélkül nem nagyítódik a dobozzal. **Aláhúzás:** szín, stílus, vastagság, távolság.
- **Egyebek:** `-webkit-text-fill-color`; `groove` és `ridge` keret, a fény és az árnyék színei; a listajelek helye; `ch`; a változókban álló
  `url()` a saját stíluslapjához képest számít; a mezők szövege nem lóg a belső margóra; `@scope`; `cqw` és társai; vízszintes görgetés.
- **Kezelés:** HTTP-jelszóablak, fájlok behúzása az oldalra.
- **Hátravan ebből:** az SVG-képekben lévő szöveg (például a jelvényeken) nem látszik.

### 9/i. A YouTube ellenőrző programja – 0.12.2

A 9/f rész feltevése téves volt: a kiszolgáló elfogadja a Fastsharkot. Az ellenőrző program (BotGuard) minden oldalnál más, és
néhány véletlenszerűen választott szabványos tulajdonságot is lekérdez egy `img` elemtől. Ha ebből egy is hiányzik, a kiszolgáló csak
`websafeFallbackToken`-t ad `integrityToken` helyett.

- **Mérés:** 54 megnyitásból nagyjából minden ötödik bukott el; a Chromiumban 18-ból egy sem. A gépi kód kikapcsolva is, a Firefox
  nevével is ugyanígy.
- **Ok:** hiányzott a `Node.ENTITY_REFERENCE_NODE` (és két társa), az `img.border`; a `crossOrigin` pedig üres szöveget adott `null` helyett.
- **Javítás után:** 45 megnyitásból 45 igazi token. Hogy a 41 másodperces hibát ez teljesen megszünteti-e, azt valódi lejátszással kell
  kipróbálni: innen a YouTube bejelentkezést kér a filmekhez.
- **Módszer, ha újra előjön:** a feladványt el kell menteni, a youtube.com egy üres lapján visszajátszani, és a lekérdezett
  tulajdonságok típusát a Chromiuméval összevetni. Csak a szabvány hiányzó részeit pótoljuk, a program becsapása nem cél.
- **Azonosító:** a YouTube az ismeretlen böngészőnek régi (ES5), pótlókönyvtárakkal teli kódot ad. Ezért ott (`is_choosy`, `net.rs`) a saját
  nevünk mellett a Firefoxé is szerepel, és a 2021-es változat jön.

**Visszajelzés a 0.12.2 után:** a hiba a felhasználónál megmaradt. A naplója szerint a kiszolgáló az első választól 2-es (függőben),
kb. 60 másodpercnyi film után 3-as állapotot küld (UMP 58-as rész), a lejátszó pedig `ump.spsrejectfailure` hibával áll le. A token
tehát nem elég: a kiszolgáló a mögötte lévő mérést is minősíti.

**Időzóna – 0.12.3.** A védett folyamat nem tudta lekérdezni az időzónát, ezért minden oldal UTC-t látott, a naptár pedig rossz órát
mutatott. 2026 decembere óta több böngészőnél is pontosan ezt a leállást okozza, ha az oldal UTC-t lát (Ladybird #17838,
mirainc/youtube-attestation-repro). Most a böngésző adja át a zóna nevét, az eltolást a beépített adatbázisból számoljuk
(`zones.rs`), és az önellenőrzés is nézi. A felhasználónál ez önmagában nem volt elég.

**Egy oldal, egy név – 0.12.4.** Az oldal és a `navigator` az ismert böngészőhöz hasonlító nevet látta, a szkriptek kérései (`fetch`, a
filmrészletek, a websocket) viszont a sajátunkat vitték. A FreeTube #10192 szerint éppen az ilyen eltérés ront el jegyeket. Most a
`user_agent_for` mindenhol az oldal címéből indul. Rendbe jött még: a beépített függvények nem mutatják a forrásukat, `Intl` a
háttérszálakban, valódi képernyőméret, a `window`, `document`, `navigator` szabványos alakja (`tests/scripts/builtin.js`).
A Shortsok azért mennek hibátlanul, mert rövidebbek annál a kb. 60 másodpercnyi filmnél, amelyet a kiszolgáló ellenőrzés nélkül is elküld.

### 9/k. A Twitch-chat és a görgethető dobozok – 0.12.4

- **Ok:** az `overflow-x` és az `overflow-y` egymást írta felül, a szkripttel görgetett `overflow: hidden` dobozok tartalma pedig nem
  mozdult. A chat ezért sosem ért az utolsó üzenethez. Most a két irány külön él, a rövidülő tartalom visszahúzza a görgetést, és a
  zárolt oldal (`body { overflow: hidden }`) kerékkel nem mozdul.
- **Ranglista:** a bitek és ajándék-előfizetések futó sávja mellett a 0.12.2-ben minden próbán szétestek a stílusok; a 0.12.4-ben egyszer
  sem. Hogy a nap javításai közül melyik oldotta meg, azt nem derítettük ki.
- **Új CSS:** `border-image`, `background-blend-mode`, `background-position-x/y`, `list-style-position`, `scrollbar-width` és `-color`,
  `env()`, `round()`, rendszerszínek, a régi `-webkit-` nevek teljes sora; a `CSS.supports` a `selector()` alakra is igazat mond.
- **Módszer:** a négy nagy oldal 14 367 deklarációjából azokat kerestük, amelyeket a Chromium ért, mi pedig eldobtunk.

### 9/l. A 0.12.4 kipróbálása után – 0.12.5

- **Steam-játékoldal:** videó alatt minden képkocka az egész képernyőt újrarajzolta egyetlen szálon, mert a videó egy
  üveghatású dobozban (`backdrop-filter`) van. Most csak a videó helye készül újra (34 helyett kb. 1,5 ms), görgetéskor pedig
  csak a szélek; a drága, változatlan dobozok képe megmarad (`Stash`), az elmosás gyorsabb. Az üveghatású részek
  ráhagyással, több szálon rajzolódnak.
- **YouTube:** a 0.12.4 (egységes böngészőnév) nem volt elég, a videók egy perc után továbbra is leállnak. A kutatás szerint a
  kiszolgáló gyengének ítéli az ellenőrző program eredményét. A beépített részek alakját a szabványhoz igazítottuk
  (felsorolhatóság, nevek, paraméterszám, konstruktorok: a Chromiummal közös 4860 tagból 1859 helyett kb. 75 tér el), és
  valódi lett a letöltések időmérése. Innen nem ellenőrizhető, mert a YouTube robotellenőrzést mutat; álcázás és
  hamisított igazolás nem lesz. Hiányzik még többek között a WebGL.
- **Twitch:** a rögzített (`fixed`) dobozok a körülöttük lévő réteg sorrendjében jelennek meg (kártya a bal oldali
  ajánlásokhoz), a hangcsúszka szélessége jó.
- **Gemini:** 16 KB-nál hosszabb válaszfejlécek, ikonbetűk (`rlig`), `attr()` nagybetűs névvel, színátmenet maszk alatt.
- **CSS:** `resolution`, `aspect-ratio`, `color`, `update`, `forced-colors` és hasonló média-lekérdezések.

### 9/m. A 0.12.5 kipróbálása után – 0.12.6

- **Steam nagy ablakban:** a 0.12.5 mérése 1180-as ablakban készült; 1920 × 1000-ben görgetéskor 300–450 ms-os megakadások
  maradtak. A nagy, elmosott és kevert háttér képe minden új elrendezésnél érvényét vesztette, és egy szálon készült újra, ráadásul
  2,7-szer akkorában. Most tartalom szerint hasonlítjuk össze (`is_same_picture`), több szálon készül, a maszkolt doboz képe pedig a
  dobozig tart. A leghosszabb rajz 451 ms helyett két mérésben 47–50 ms, egy harmadikban
  egyszer 143 ms (a háttér egyszeri újraépítése, oka nyitott). **Méréshez mindig nagy ablakot is használj.** (Az `akad.sh` ~250 ms-os szünetei a
  mérőszkript kattintásai közti idő, nem megakadás.)
- **YouTube:** a lejátszó 24 helyben ellenőrizhető tulajdonságából 23 (puffer, kvóta, kodekváltás, `waiting`, Range, óra, titkosítás, iframe,
  WebAssembly, IndexedDB) a Chromiuméval egyezik (a `mediaCapabilities` nálunk igent mond a VP9-re, a próba-Chromiumban nem), így a leállás oka
  valószínűleg nem ott van. A naplóban a kiszolgáló 58-as része `08 03 10 0a`:
  elutasította az igazolást.
- **Nyitott eltérés:** idegen `this`-szel hívott DOM-függvény a Chromiumban mindig `TypeError`; nálunk 2756-ból 807 nem dob hibát.
  A javítás (a hívás elején a prototípuslánc ellenőrzése) minden DOM-hívást érint, ezért előbb a költségét kell megmérni.
- **Hordozható mód:** ha a program mellett van `fastshark-adatok` mappa, minden adat abba kerül. Az exében verzióadat és leíró
  (manifest) is van. A Windows figyelmeztetését csak digitális aláírás szüntetné meg biztosan.

### 9/n. Memóriaszámok és a YouTube igazolása – 0.12.7

- **Memória:** a Windowson kiírt szám a lefoglalt (commit) memória volt, benne azzal is, amihez a program még nem nyúlt. Most a
  Feladatkezelő száma: a folyamat saját, használatban lévő memóriája (`PrivateWorkingSetSize`, régebbi rendszeren lapszámlálás).
- **YouTube, mérés (a felhasználó engedélyével):** ugyanaz a Google-féle igazoló szkript nálunk és a Chromiumban is hibátlanul lefut, a
  token elkészül. A Google értékelése (titkosított) nálunk 62, a Chromiumban 65 bájt. A naplóban a lejátszó minden kérésben elküldi az
  igazolást, a kiszolgáló mégsem fogadja el.
- **Amit a szkript keres:** futásonként véletlen mintát vesz a Chrome beépített neveiből. A Chromium 986 nevéből nálunk 531 hiányzik
  (WebGL, SVG-szűrők, WebRTC, beszéd, érzékelők…); a `NetworkInformation` és a `SpeechSynthesisEvent` minden futásban szerepelt.
  Valószínű ok, de nem bizonyított. Üres neveket nem teszünk be: egy név csak a valódi működéssel együtt jöhet.

### 9/o. A felhasználó Chrome- és Fastshark-naplója – 0.12.8

- **Nem a név az ok:** tiszta Firefox-azonosítóval (csak tesztváltozatban) is `58:0803100a` jött. A Chrome ugyanarra a videóra
  az első kéréstől `0801`-et (rendben) kap. A Chrome be volt jelentkezve, a Fastshark nem, ez a két mérés közti eltérés.
- **A motor jól futtatja az igazolót:** elmentett programmal, hálózat nélkül a két motor ugyanannyi (58) kivételt dob, és mindkettőben
  elkészül az eredmény. A megfigyelt különbség: a programban keresett 7 név hiányzik nálunk.
- **Javítva:** az `Animation` nem volt közzétéve (a YouTube kódja `ReferenceError`-t dobott); szabványos típust kapott a `FileList`,
  `DOMRectList`, `DOMStringMap`, `FontFaceSet`, `DataTransferItemList`, `Geolocation`; új a `DOMPointReadOnly`, a `DOMQuad`, a szűrők teljes
  SVG-felülete és az SVG-animációs elemek osztályai. Hiányzó név: 531 helyett 483; ebből 225-öt a Chrome, a Firefox és a Safari is ismer.
- **Sorrend a továbbiakhoz** (mind valódi működéssel): WebGL, Navigation API, CSS Typed OM, URLPattern, SharedWorker, beszéd (Windows
  saját hangjai), WebCodecs, WebRTC, WebTransport.
- **Még üres mögötte:** `FontFace` nem tölt be betűt, `document.fonts.check()` mindig igaz.

### 9/p. Google-bejelentkezés és újabb szabványos részek – 0.12.9

- **Bejelentkezés:** az e-mail-cím után a Google „nem biztonságos böngésző” üzenettel utasít vissza. A bejelentkező oldalon ugyanaz az
  igazoló program fut, mint a YouTube-on: az automatizálás jeleit (nálunk nincsenek) és véletlen böngészőneveket keres. Az ok ezért
  valószínűleg közös. A Google előírása szerint a böngésző a saját nevén mutatkozzon be, más böngészőnek ne adja ki magát.
- **Új, működő részek:** Trusted Types (az `eval` is elfogadja; a CSP-beli kikényszerítés még nincs meg), URLPattern, CookieStore (a `change`
  csak a lap saját módosításaira szól), CSS Typed OM. Csak akkor készülnek el, ha egy lap kéri őket. Hiányzó név: 447, ebből
  189-et mindhárom nagy böngésző ismer.
- **Görgethető magasság:** a negatív alsó margó és a belső margó most a szabvány szerint számít.
- **Következik:** WebGL, Navigation API, SharedWorker, beszéd, WebCodecs, WebRTC, WebTransport.

### 9/q. Sima görgetés

- A görgő egy lépése 100 képpont, és 0,1–0,2 mp alatt fut ki (`glide.rs`); a közben érkező lépések törés nélkül folytatják. Tapipad és
  húzott görgetősáv: azonnali. Ha a Windowsban ki vannak kapcsolva az animációk, a görgetés is azonnali. A billentyűk is simán görgetnek.
- Ami épp görög, az a célig megtartja a görgőt; a külső doboz csak utána kapja meg.

### 9/r. WebGL alap

- WebGL 1 videokártya nélkül (`script/webgl.js`, csak kérésre töltődik be): a GLSL-árnyalókból a saját szkriptmotorunk kódja lesz, a
  háromszögeket mi töltjük ki. Megvan: pufferek, textúrák, kockatérkép, mélység, stencil, keverés, vágás, rajzolás textúrába,
  `OES_standard_derivatives`, `OES_element_index_uint`. A gyártó neve az igazi: „Fastshark”.
- 53 vizsgálat egyezik a Chromiummal (`tests/scripts/webgl.js`); a three.js jelenete szemre azonos.
- **Lassú:** egyszerű árnyalóval 400 × 300-ban 28 ms egy kép, a three.js nagy árnyalójával ~770 ms (a `main` nem fordul gépi kódra, oka
  nyitott). Aki `failIfMajorPerformanceCaveat`-et kér, nem kap WebGL-t. Nincs: WebGL 2, élsimítás, kicsinyített textúraszintek.

### 9/s. Kisebb szabványos részek – 0.13.0

- Új: `document.all` tartalma, `performance.eventCounts`, `CloseWatcher`, `bitmaprenderer`, `ClipboardItem` (szöveg másolása),
  `startViewTransition` (áttűnés nélkül, azonnal vált), `SVGAngle`, `SVGAnimatedLengthList`, néhány esemény osztálya.
- Hiányzó név: 421, ebből 164-et mindhárom nagy böngésző ismer. Nagy csoportok: WebGPU (~45), WebRTC (~25), WebCodecs (~12),
  Navigation API (~8, csak teljesen érdemes: a lapok a jelenlétére építenek), médiafelvétel, beszéd, WebTransport, SharedWorker.

### 9/t. Felolvasás, közös worker, dekódolók a szkripteknek – 0.14.0
- **Felolvasás** (`speechSynthesis`): a Windows saját hangjaival, a böngésző folyamatában (`speech.rs`, `os/voice.rs`); a lapok sorban
  beszélnek, és egy lap csak a sajátját állíthatja le. Linuxon nincs hang, ott üres a lista.
- **`SharedWorker`**: egy webhely lapjai közösen használják, az utolsóval együtt áll le (`script/worker.rs`). Csak egy folyamaton belül közös.
- **`navigator.wakeLock`**: ébren tartja a képernyőt, amíg a lap látszik (csak Windowson van hatása).
- **WebCodecs-dekódolók** (`script/codecs.rs`): `VideoDecoder`, `AudioDecoder`, `VideoFrame`, `AudioData`; mindegyik külön szálon, a
  meglévő saját dekódolókkal. Kódolók nincsenek.
- **Mérések**: `largest-contentful-paint`, `event`, `first-input`, szerveridők. A `caretPositionFromPoint` és a `caretRangeFromPoint` valódi
  helyet ad, eddig mindig `null` volt. Az IndexedDB-ben van `getAllRecords`.
- Memória 20 egyszerű lappal (Linux): 0.12.7: 114 MB, 0.13.0: 122 MB, 0.14.0: 120 MB. Teendő: a 0.12.8–0.13.0-ban hozzáadott felületek is
  csak akkor jöjjenek létre, amikor egy lap kéri őket (`onDemand`).
- A mintákat Chromium adta; a közös workerét és a rekordokét helyi http-címről, mert `file:` címről másképp viselkedik.

### 9/u. Navigation API, saját fájlok, szövegkiemelés, AudioWorklet – 0.15.0
- **Navigation API**: minden út (`go`, link, űrlap, `pushState`, vissza/előre) az `attempt` függvényen megy át; amíg egy lap nem kéri a
  `navigation`-t, semmibe sem kerül. A böngésző (`tab.rs`) minden bejegyzéshez kulcsot, azonosítót és az elmentett állapotot őrzi
  (bejegyzésenként 4 MB, laponként 32 MB), és egy lapnak csak a vele azonos eredetű, szomszédos bejegyzéseket adja oda. Ettől a
  `history.state` újratöltés után is megmarad. A felhasználó „vissza” gombja másik oldalra nem küld `navigate` eseményt.
- **Saját fájltár** (OPFS, `navigator.storage.getDirectory`): az IndexedDB-re épül; munkás-szálban `createSyncAccessHandle` is van, a
  zárolás a folyamat egészére érvényes (`database.rs`, `Held`). Minden kiírás a teljes fájlt menti, nagy fájlnál ez lassú.
- **Szövegkiemelés** (`CSS.highlights`, `::highlight(név)`): háttér, betűszín, aláhúzás (`select.rs`, `paint.rs`).
- **`AudioWorklet`**: a szkript saját szálon fut; a hangszál 128 mintánként vár rá, élőben legfeljebb 40 ms-ot (`script/sound.rs`).
- Memória: üres lapnál nincs mérhető növekedés, mert minden csak használatkor jön létre.

### 9/v. Mozgó képek, AVIF, képválasztás, felvétel – 0.16.0
- **Animált GIF, WebP és PNG** (`flipbook.rs`): eddig mindegyiknek csak az első kockája látszott. Egy szál lapoz minden képet, de csak
  azt, amelyet két másodpercen belül kirajzoltak; a kicsik kockáit megjegyzi (képenként 512 KB). 120 különböző hangulatjel: egy mag 2%-a.
- **AVIF-képek** (`media/still.rs`) a saját AV1-dekóderrel: csempés, átlátszó, forgatott is. Az `Accept` fejlécben nem kérjük, mert a
  WebP kibontása olcsóbb.
- **`<picture>`, `srcset`, `sizes`** (`srcset.rs`): eddig mindig az alap kép látszott, sokszor a kicsi. A választás a Chromiumé.
- **Kicsinyítés**: saját, gyorsabb szűrő (`image.rs`, `smaller`).
- **Kódolók** (`media/encode.rs`): VP9 és Opus; rájuk épül a `VideoEncoder`, `AudioEncoder` és a `MediaRecorder` (saját WebM-író a
  preludéban). A VP9 egy szálon 640×360-nál kb. 25 ms képenként, 720p-nél kb. 78 ms: ott a felvétel kihagy képeket.
- **Folyamok**: `canvas.captureStream`, `createMediaStreamDestination`/`Source`, `video.srcObject`. Kamera és mikrofon: 17. lépés.
- **`ImageDecoder`**: képek kockánként a szkripteknek.

### 9/w. Görgetéshez kötött mozgás, horgonyzás, beállás – 0.17.0
- **Görgetéshez kötött animációk** (`css/timeline.rs`, `motion.rs`): `animation-timeline`, `scroll()`, `view()`, elnevezett idővonalak,
  `animation-range`; szkriptből `ScrollTimeline` és `ViewTimeline`.
- **Horgonyzott elhelyezés** (`css/anchor.rs`, `layout/anchor.rs`): `anchor-name`, `anchor()`, `anchor-size()`, `position-area`,
  `@position-try` és az átfordulások. Ettől kerülnek a felugró menük és buborékok a gombjuk mellé. Ha a horgony görgethető részben van,
  görgetéskor újra elrendezzük. A megjegyzett jó hely az utolsó kirajzolt képé, ahogy a Chromiumban.
- **Beállás** (`layout/snap.rs`): `scroll-snap` egérrel, billentyűkkel és szkriptből; új elrendezés után is ugyanazon az elemen marad.
- **Méretek**: `interpolate-size` (mozgás `height: auto`-ig), `field-sizing: content` (a mező a szövegével nő), `place-self` a helyhez
  kötött dobozokon.
- **Szabályok a szkripteknek**: deklarációk az egymásba ágyazott szabályok között (`CSSNestedDeclarations`), `@position-try`,
  `@font-feature-values`, `@font-palette-values`, `@view-transition` (az utóbbi három még nem változtat a képen).
- **Lapváltás**: `pagereveal` és `pageswap`.
- **Nagy árnyékok**: a `box-shadow: 0 0 0 9999px` lekerekített saroknál 3,5 mp helyett 40 ms, és nem foglal több száz MB-ot. Egy
  véletlenszerűen elrontott oldal vezetett rá.

### 9/j. Szkriptek gyorsítása: legfeljebb a Chromium idejének 1,5-szerese – folyamatban

A felhasználó ötletei nyomán, a mostani futtatási munka után:

- **Beolvasott szkriptek mentése lemezre.** Ismételt megnyitáskor a szkriptek beolvasása (YouTube: kb. 0,5 s, Twitch:
  kb. 0,75 s) nagyrészt megspórolható. A böngésző adatmappájába, webhelyenként elkülönítve; betöltéskor ellenőrizni kell,
  mint minden ellenséges bemenetet. Gépi kódot nem mentünk: memóriacímekhez kötött, és lemezről futtatni kockázatos.
- **Több szál.** Egy oldal szkriptjei csak sorban futhatnak. Háttérszálra a beolvasás és a memóriatakarítás egy része
  (YouTube: kb. 1,1 s) tehető.

### 10. Videó II.: minden formátum ✔ (0.12.0; VP8 és H.265: 0.18.0)
AV1, 10 bites VP9 és HDR (a képernyőhöz igazított színekkel), MP3, FLAC, WAV és Ogg (Opus, Vorbis).
**Feltétel:** minden formátum próbafájlja végigmegy és tekerhető, a hibás fájlok próbája egyiknél sem okoz összeomlást, és
az 1080p-s, 30 képes AV1 kihagyott kép nélkül megy.

### 11. Videó III.: hardveres dekódolás és kódolás Windowson ✔ (0.18.3)
- **Külön folyamat** (`film.rs`): minden webhely, amely videót mutat, kap egyet; 20 mp nyugalom után véget ér. Ugyanúgy el van zárva, mint a
  webhelyeké, csak a videókártya kezelőjének könyvtárait engedi be. A webhely a böngészőn át küldi a mintákat, a képek közös memóriában
  jönnek vissza. A böngésző egyik félnek sem hisz: a méretet, a helyek sorrendjét és a mennyiséget is ellenőrzi.
- **Dekódolás, közvetlenül** (0.18.1; `dx/`, `os/dx.rs`): a VP9, a H.265 és az AV1 fejléceit mi olvassuk, és a kocka adatait a videóegység
  kezelőjének adjuk (DXVA). Így nem kell hozzá a Windows külön letölthető bővítménye, amelyet az elzárt folyamat nem is érne el. Első használat
  előtt a gép kibont egy 14 képes próbafilmet; ha nem ugyanaz jön ki, mint a saját dekóderünkből, azt a formátumot nem bízzuk rá.
- **Dekódolás, a Windowson át** (`os/film.rs`): H.264 és VP8, valamint tartalékként a többi is. Minden
  egységet végignéz, elsőként a processzorba építettet (Intel, AMD): onnan olcsóbb visszaolvasni a képet, és a nagy kártya pihenhet.
  Csak 640×480 felett, és ha az egység az adott méretet is tudja. Bármi hiba esetén a lejátszó a legközelebbi kulcskockától a saját dekóderrel folytatja.
- **A felvétel folyamata** (0.18.2) külön van a lejátszásétól, mert a gyártók kódolói a teljes elzárásban nem indulnak. Először ott próbáljuk,
  utána enyhébb jogokkal: 1. semmit sem írhat, és a felhasználó saját fájljait nem olvassa; 2. semmit sem írhat. Ennél többet webhely miatt sosem kap.
  Csak nyers képet lát, amelynek nincs elrontható fejléce; filmet kibontani itt nem lehet. A hálózatot ez a két szint nem zárja el.
- **Kódolás**: az egységek H.264- és AV1-kódolója a `VideoEncoder`-hez; a `MediaRecorder` MP4-be is ír (H.264 és Opus, saját író).
  Használat előtt minden kódoló készít nyolc képet, amelyet a saját dekóderünk ellenőriz. Ha egy gépen nincs jó hardveres kódoló, a Windows
  szoftveres H.264-kódolója veszi át (0.18.3); ahol az sincs (N kiadás), az MP4-et nem ígérjük, és marad a saját VP9.
- **Tartalék:** mindegyikhez van saját dekóder is. Új a H.265 (`h265.rs`, 8–12 bit) és a VP8; mindkettő 1080p-n is kihagyás nélkül megy a
  processzoron. A hang mindig szoftveres: az asztali gépekben nincs hozzá külön egység, és a processzornak alig munka.
- **Mit tud a gép:** `fastshark://video`; részletesen, a lehetséges akadályokkal: `fastshark://video-proba` vagy `--video-report`. Kikapcsolás: `--no-hardware`. Linuxon a teljes út a saját
  dekóderrel próbálható: `FASTSHARK_FILM=1`.

- **Mérés valódi gépen** (Intel UHD és RTX 4060, 0.18.3): a H.265, a VP9 és az AV1 mindkettőn képpontra egyezik, elzárva is. A VP9 képenként
  3,6 ms 1080p-ben és 9,6 ms 4K-ban az Intelen (átlapolás előtt 5,3 és 19,8). H.264-felvétel 1080p-ben: Intel 16 ms, a Windows szoftveres
  kódolója 6 ms képenként. Az NVIDIA kódolója elzárás nélkül sem indul (0x8000FFFF), az AV1-felvétel kimarad.

**Feltétel (a sebesség kimérve; a processzor terhelése és a kihagyott képek hosszabb lejátszásnál még nem):** 4K, 60 kép/s kihagyott kép nélkül egy hardveres dekóderrel rendelkező gépen, a processzor terhelése
1080p-nél legfeljebb a mostani fele, és 1080p, 30 kép/s felvétel kihagyott kép nélkül. Ezt csak valódi Windowsos gépen lehet kimérni.

### 12. Videó IV.: hang és kényelem – részben kész (0.12.0)
Hátravan: hangeszköz választása, `AudioWorklet`.

**Egyenletes adás** ✔ (0.19.1): a Twitch 1080p60-as adása a felhasználó gépén akadt. Valódi Windowson mérve az oldal csak 40–45 képet kapott
másodpercenként, mert a rendszer órája 15,6 ms-os lépésekben jár: rövid várakozás előtt most pontosabbat kérünk (`waiting.rs`), hosszú előtt
elengedjük. A folyamatainknak nincs ablakuk, ezért a Windows takarékos magra tehette őket: amelyiknek látható lapja van, az gyorsat kér
(`Child::hurry`). A H.264 képei is átlapolva jönnek a kártyáról (`Copies`). Ha a gép így sem bírja, a lejátszó azokat a képeket hagyja ki, amelyekre
más nem épül, és jelenti is (`dropped`): a Twitch automatája ettől vált kisebb minőségre. Próbához a valódi Twitch-lejátszó helyi adással is megy.

**Kép a képben** ✔ (0.19.0; `small.rs`): a videó külön, mindig felül lévő kis ablakban megy tovább, más lapra váltva is. A webhely folyamata rajzolja,
ugyanazzal a közös memóriával, mint a lapokat; ablakot csak a felhasználó kattintása után kap. A jobbgombos menüből bármely oldalon indítható
(Shift+jobb gomb akkor is a mi menünket hozza, ha az oldal a sajátját tenné ki).

Web Audio (`AudioContext`, a gyakori csomópontok), felirat a `<track>` elemből, kép a képben, hangeszköz választása.
**Feltétel:** a Web Audio próbák kimenete megegyezik a Chromiuméval; a felirat a jó pillanatban jelenik meg; a kis ablak a
lapváltás után is játszik.

### 13. CSS I.: ami a legtöbb oldalon számít – kész (0.17.0)
Egymásba ágyazott szabályok (`&`), `@container`, `@scope`, `:active`, `outline`, `text-shadow`, `cursor`, `user-select`,
`mix-blend-mode`, `isolation`, `backdrop-filter`, egy képként áttetsző dobozok, `border-image`, `background-attachment`, `animation-play-state`,
`scroll-behavior`, `scroll-snap`, vízszintes görgetés. A `CSS.supports` és az elrejtett elemek `getComputedStyle` válasza legyen igaz.
**Feltétel:** a 2. lépés tíz oldala és tíz újabb, szkriptekkel együtt is 3%-on belül van a Chromiumhoz képest.

### 14. CSS II.: a ritkábbak ✔ (0.21.0)
A három nagy böngésző 450 közös tulajdonságából 120 volt ismeretlen, most 16; a `getComputedStyle` 310 helyett kb. 26-nál ad üres választ. Mindegyik
rész képernyőképen egyezik a Chromiummal.
- **Szöveg** (`css/words.rs`, `layout/inline.rs`): függőleges írás (`writing-mode`), `ruby`, automatikus elválasztás (`hyphens: auto`, magyarul is),
  hangsúlyjelek, `text-stroke`, `paint-order`, `tab-size`, `word-spacing`, `text-align-last`, `quotes`, `@counter-style` és minden számozás (`css/numbers.rs`).
- **Álelemek**: `::first-letter`, `::marker`, `::selection`, `::backdrop`, `::target-text`; az űrlapok állapotai (`:user-invalid`, `:in-range` és társai).
- **Térbeli átalakítás** (`layout/depth.rs`): `perspective`, `preserve-3d`, hátlap elrejtése.
- **Alakzatok** (`css/shape.rs`): `clip-path`, `shape-outside`, `offset-path`, mozgatva is.
- **Elrendezés**: `subgrid`, `zoom`, `contain`, `resize`. A **sötét megjelenés** (`color-scheme`, `light-dark()`, `prefers-color-scheme`) a beállításokban
  választható.
- **SVG** (`svg/`): szöveg, CSS-átalakítások és -szűrők, jelölők, `foreignObject`.
- **HTML-alapok**, amelyek teljesen hiányoztak: a `<dialog>` és a `<legend>` kinézete, a listadobozok.

Hátravan: `::first-line`, `text-box-trim`, `font-size-adjust`, `font-palette`, `math-*`, `view-transition-*`, `animation-composition`.

### 15. Hétköznapi használat I.: űrlapok és lapok ✔ (0.12.0; letöltés: 0.20.0)

Rendes lenyíló lista, kijelölés egérrel a mezőkben, fájlfeltöltés, dátum- és színválasztó, jobb gombos menü, lapok húzása, a legutóbbi
lapok visszaállítása, HTTP-jelszóablak, folytatható letöltés.
**Feltétel:** egy levelező, egy fórum és egy webáruház minden alapművelete elvégezhető.

### 15/b. Szerkeszthető oldalrész ✔ (0.19.0)
A `contenteditable` és a `designMode` (a `prelude.js` „Text of the page that the user can change” része): kurzor, mozgás a billentyűkkel, írás, törlés,
bekezdések és listák, beillesztés, kivágás, visszavonás, félkövér és társai, `beforeinput` és `input`, valamint az `execCommand` ezekhez tartozó parancsai.
A próbák betűre egyeznek a Chromiummal (`tests/scripts/editing.js`), és valódi billentyűkkel ugyanazt adja a Quill, a ProseMirror, a Slate és a Lexical is.
Hátravan: az árnyékfában (shadow DOM) lévő szerkesztők, húzás egérrel, egyes `execCommand`-parancsok (szín, igazítás, lista).

### 16. Hétköznapi használat II.: ami egy böngészőtől elvárható – elkezdve (0.19.0)
**Előzmények** ✔ (`history.rs`, Ctrl+H): kereshető, egyenként és egyben törölhető, legfeljebb 5000 oldal, csak a gépen; a címsor ezekből ajánl.

**Beállítások** ✔ (0.20.0; `prefs.rs`, Ctrl+,): kereső, induláskori lapok, háttérlapok fagyasztása, előzmények. **Letöltés** (`downloads.rs`): ha megszakad,
magától folytatja (`Range` és `If-Range`, tehát csak ugyanazt a fájlt), szüneteltethető; a böngésző bezárása után nem folytatható.

**Felugró ablakok** ✔ (0.20.0): a `window.open` egy új lapot nyit és egy ablakot ad vissza: üzenetek mindkét irányban, `closed`, `close`, `focus`, cím
(azonos eredetnél olvasható is), név szerinti célzás. A lapok közti ismeretséget a böngésző tartja (`frames.rs`: `Popup`), és csak ismerősök
üzenhetnek; a `Cross-Origin-Opener-Policy: same-origin` megszünteti. Hátravan: azonos eredetű ablak dokumentumának és függvényeinek közvetlen elérése
(minden lap külön szálon, külön memóriában fut), a `document.write` üres ablakba, a méret és a hely.

Reklám- és követésszűrő, jelszavak titkosított mentése, előzmények keresése, nyomtatás PDF-be, önfrissítés, beállítások oldala. A
szűrő a memórián és a sebességen is sokat segít, mert amit nem tölt le, azt nem is futtatja.
**Feltétel:** egy hétig fő böngészőként használható.

### 17. Webes felületek a maradékból – elkezdve (0.21.0–0.26.0)
A három nagy böngésző közös felületeiből 93 hiányzik. Üres vagy hamis nevet nem veszünk fel.
- **A lapok saját szabályai** ✔ (`rules.rs`): a `Content-Security-Policy` fejléc és `<meta>`. Amit a webhely megtilt magának (idegen szkript, `eval`, kép,
  kérés, keret, űrlap célja), azt nem töltjük be és nem futtatjuk; a lap értesül róla (`securitypolicyviolation`, `ReportingObserver`). A csak jelentést
  kérő változat is működik, de a webhely kiszolgálójának (`report-uri`) nem küldünk jelentést. Hátravan: a `style` attribútum tiltása, az átirányítás
  utáni cím ellenőrzése és a `sandbox` szabály.
- **Hivatkozás egy szövegre** ✔: `#:~:text=…` a keresett részhez görget és kiemeli.
- **Játékvezérlő** ✔ (`pads.rs`): az XInput-vezérlők Windowson, rezgéssel. Csak a látható lap kapja meg, és csak egy gombnyomás után.
  A 0.21.0 emiatt igazi Windowson nem indult (a rendszerfájlt az elzárt folyamatok is kérték); a 0.21.1 javítja. Új
  rendszerfájlt a program nem kérhet induláskor.
- **WebGL 2** ✔ (0.22.0; `gl/`, `script/gl.js`, `gpu.rs`): a videokártya OpenGL-jével, webhelyenként külön, elzárt folyamatban. A lap hívásai
  bájtsorként mennek oda, ahol a gép mindet ellenőrzi (méretek, indexek, formátumok), az árnyalókból pedig csak ismert szavak jutnak a meghajtóhoz.
  A WebGL 1 is ezt használja; OpenGL 4.3 nélkül marad a szoftveres út (9/r), ott WebGL 2 nincs. `FASTSHARK_GL=0` kikapcsolja.
- **WebRTC** ✔ (0.23.0; `rtc/`, `script/rtc.js`, `script/rtc.rs`): hívás két böngésző között, hanggal, képpel és üzenetekkel (`RTCDataChannel`).
  - A megegyezés (SDP) saját; a titkosítást és a csomagokat a `str0m` könyvtár intézi. Hang: Opus; kép: VP8, VP9, H.264 (küldeni csak ott, ahol a
    Windowsnak van kódolója), AV1 (csak fogadni). A kép mérete és minősége a vonalhoz igazodik.
  - **Rossz vonalon** az elveszett képcsomagok újra jönnek, a hang hiányzó darabjait a dekóder pótolja. Chromiummal, 5% veszteségnél is
    másodpercenként 25 kocka mindkét irányban.
  - **Elzárás:** a webhely folyamata nem éri el a hálózatot; a csomagokat a böngésző folyamata viszi (`ways.rs`), és idegennek csak bemutatkozó
    kérdést enged, amíg az nem válaszolt. A gép saját címe helyett a lap véletlen `.local` nevet lát.
  - Közvetítő kiszolgálón (TURN) át is megy: UDP-n, és ahol azt tiltják, TCP-n vagy titkosított vonalon (0.24.0; `line.rs`).
- **Kamera, mikrofon, képernyő** ✔ (0.23.0; `capture.rs`, `os/eyes.rs`): `getUserMedia`, `getDisplayMedia`, `enumerateDevices`. A böngésző kérdez
  rá, a válasz a lap webhelyére és a böngésző bezárásáig szól; a képernyőre minden alkalommal külön, és a teljes képernyő helyett egy
  ablak is választható (0.24.0). Amíg egy lap hall vagy lát, a fülén ● áll.
  A hangból kiszűri a saját hangszóró visszhangját és a zajt (`echo.rs`, `sonora`). Kamera csak Windowson; igazi kamerával még nem próbáltuk.
  Próbához: `--fake-devices`.
- **Jelkulcsok** ✔ (0.25.0; `passkey.rs`, `keys.rs`, `os/keys.rs`): belépés a Windows Hellóval, biztonsági kulccsal vagy telefonnal
  (`navigator.credentials`). A kérdést a Windows teszi fel, a kulcs nála marad. Hogy melyik webhelynek szól, azt a böngésző folyamata
  dönti el: csak a címsorban látható oldal kérhet, és csak a saját tartományára. A készülék adatait az oldal nem kapja meg (`none`).
  Nincs még: ajánlás a névmező alatt (conditional), rokon tartományok, PRF és largeBlob. Igazi Windows Hellóval még nem próbáltuk; a
  `--fake-devices` és az önellenőrzés próba-hitelesítőt használ.
- **A kapcsolat adatai** ✔ (0.25.0; `certificate.rs`): lakat a cím előtt, titkosítatlan oldalnál áthúzva, pirosan. Rákattintva látszik, ki
  igazolta a kiszolgálót, és meddig. A Google szabályzata is elvárja, hogy ezt meg lehessen nézni; a belépés elutasításának ez nem oka.
- **Beágyazott keretek a valódi ablakban** ✔ (0.26.0): egy másik webhelyről beágyazott oldal (YouTube-lejátszó, reklám, belépő ablak) az ablakban
  eddig **mindig üres maradt**: az ablak elnyelte a keret „megnyíltam” üzenetét. Az ablak nélküli próbák ezt máshogy kapják, ezért nem látszott.
  Az egymást fedő keretek sorrendje is a lapé (véletlen volt). Tanulság: ami az ablakon múlik, azt az ablakban is ki kell próbálni.
- **Fókusz** ✔ (0.26.0): az ablak `focus` és `blur` eseménye és a `document.hasFocus()`: más programra, más lapra vagy keretbe lépéskor, a Chromium
  sorrendjével. Ha a lap a `blur` közben máshová teszi a fókuszt, az marad (felugró ablakok használják).
- **Időzítők háttérben nyitott lapon** ✔ (0.26.0): a háttérben indított ismétlődő időzítő akkor is másodpercenként egyszer járt, amikor a lapot már nézték.
- **Egyetlen lap megosztása** ✔ (0.26.0; `share.rs`): hívásban a képernyő helyett egy másik lap is választható, a kereteivel és az egérnyíllal. A
  megosztott lap háttérben is rajzolja magát, a fülén „Megosztva” áll, és a menüjéből le lehet állítani. A hangja is átmegy (0.28.0),
  a benne lévő idegen keretekével együtt, de a webhely többi lapjáé nem: a lapok hangját külön keverjük (`Mixer::copy`).
- **Másolás és beillesztés** ✔ (0.26.0): a lapok megkapják a `copy`, `cut` és `paste` eseményt (egy korábbi szigorítás óta egyik sem érkezett meg),
  formázott szöveggel; képet is lehet beilleszteni (képernyőkép a csevegőbe) és `navigator.clipboard.write`-tal másolni.
- **Billentyűk előbb a lapnak** ✔ (0.26.0): `Ctrl+C`, `V`, `X`, `A`, `F`, `D`… először a lapé, és csak akkor az ablaké, ha a lap nem kérte magának. A
  böngésző csak olyan billentyűt hajt végre, amelyet a felhasználó az imént tényleg lenyomott.
- **Kérdés keretből** ✔ (0.26.0): az `alert`, `confirm` és `prompt` a keret webhelyének nevével jelenik meg.
  A keresés (`Ctrl+F`) a keretekben is talál, és odagörget.
- **Több képméret egyszerre** ✔ (0.26.0; simulcast): csoportos hívásban a kép három méretben megy, és a kiszolgáló mindenkinek azt adja, amelyik a
  vonalára való. Ha szűk a vonal, a legkisebb megy el elsőként. A lap a megszokott módon kéri (`sendEncodings`, `rid`).
- **Végponttól végpontig titkosított hívás** ✔ (0.26.0; `RTCRtpScriptTransform`, `createEncodedStreams`): a lap szkriptje a kódolt képet és hangot
  útközben titkosíthatja, így a hívás kiszolgálója sem látja.
- **Beillesztés gomb** ✔ (0.26.0): `navigator.clipboard.readText` és `read`; a böngésző rákérdez, a válasz a webhelyre és a bezárásig szól.
- **Helymeghatározás** ✔ (0.24.0; `os/place.rs`): a Windows helyszolgáltatásával, ugyanazzal a kérdéssel, mint a kamera.
- **Hátravan a hívásokból:** a mi `.local` nevünk megmondása a házon belüli többi gépnek (a Windows tűzfala rákérdezne), üres üzenet küldése, újraküldés, ha a lap letiltja az `rtx`-et (ezt a kettőt a `str0m` könyvtár
  nem tudja), a teljes képernyővel a gép hangja.
- Hátravan, nagyság szerint: WebGPU (a hiány nagy része), WebTransport, EME ClearKey.

### 17/b. A 0.22.0 kipróbálása után – 0.24.0
A Reddit a mi gépünket minden böngészővel kitiltja, ezért a leírt hibákat a korábban elmentett sablonjai és stíluslapja alapján, saját oldalakon kerestük.
- **Nagy képek** ✔: a 16 384 képpontnál hosszabb kép nem látszott. Véletlen próbák (egymásba tett dobozok, mindkét böngészőben megmérve): 1500 képes
  elrendezésből 677 tért el a Chromiumtól, most 145; 2000 szövegesből 493, most 313, a maradék nagy része `<span>`-ba tett doboz és úsztatás.
- **Amit ez még megmutatott** ✔: soron belüli dobozból (`inline-block`) eltűnt a kiemelt helyzetű elem; a `max-height`-os rugalmas doboz nem
  zsugorította a görgethető belsejét (legördülő listák, felugró ablakok); a gomb nem örökölte a `white-space`-t; `align-content` és `justify-items`
  egyszerű dobozban; `aspect-ratio` a szabvány szerint.
- **Kéretlen hang** ✔: ha egy videó kicsi vagy nem látszik, és a felhasználó nem kattintott rá, magától nem szólalhat meg (két másodperc
  türelem után megáll); szigorúbb a Chromiumnál. A némítva magától induló videó csak akkor megy, amikor látszik.
- **A Reddit keresője** ✔ (0.27.0): a Lit könyvtár a figyelő függvényt adja át beállításként is, ezt „előbb szóljon” jelnek vettük, ezért a külső
  elem mindig egy betűvel lemaradva kapta az értéket, és azt írta vissza. Egymásba ágyazott mezőkkel most egyezik a Chromiummal.

### 19. HTTP/3 és a 0.25.0 hibái (0.27.0)
- **HTTP/3** ✔ (`quick.rs`): a `quinn` és a `h3` könyvtárral. A kiszolgáló `Alt-Svc` ajánlatára váltunk, a következő indításkor (`http3.txt`)
  már az első kérés is így megy. Ha a hálózat nem engedi (UDP), csendben marad a HTTP/2; kikapcsolva: `FASTSHARK_HTTP3=0`. Saját kiszolgálóval
  (Caddy) ellenőrizve; a valódiakkal a Windows-ellenőrzés egy külön lépése próbálja, eredménye csak tájékoztat.
- **TLS 1.3** eddig is volt; a lakat most megmondja, melyik változat és melyik HTTP van használatban.
- **Videók a posztokban** ✔: a felsorolt bejegyzésekben (`article`, `role=article/feed`) lenémítva indulnak, és az oldal `volumechange` eseményt
  kap róla. Hang attól lesz, hogy a felhasználó a filmre kattint.
- **Elrendezés** ✔: a pozicionált, áttetsző vagy szűrt szövegközi elem dobozként tartja a tartalmát, és hozzá igazodnak a benne lévő `absolute`
  részek; a rögzített és az oldalhoz tartozó dobozok a lapbeli helyük szerint fedik egymást; doctype nélküli oldalak szabályai (mezők mérete, képes
  sorok magassága, ablakot kitöltő `body`, százalékos magasság). Ettől jó a menetrendek.hu és a Jellyfin belépő oldala.
- **Hátravan:** a `nextHopProtocol` még találgat; több sorra tört elemnél az `absolute` rész a saját sorához igazodik; a doctype nélküli oldalakon a
  mértékegység nélküli méretek és a kis- és nagybetűt nem különböztető osztálynevek; a `scrollTo` még nem ad ígéretet vissza.

### 20. A hiányzók folytatása (0.28.0)
- **Szkriptek hangja** ✔: a Web Audio hangja 25 ezredmásodpercenként kihagyott pár mintát, mert a megkezdett blokk maradékát eldobtuk. Ez minden
  így előállított vagy átvezetett hangot rontott. Mérve: hívásban 5 másodperc alatt 188 törés helyett 0.
- **Hangszóró választása** ✔ (`setSinkId`): videó, hangfelvétel, hívás és Web Audio is szólhat a megszokottól eltérő eszközön, és közben váltható.
  Két próbahangszóróval mérve mindegyik hang csak a saját helyén szólt. Hátravan: szólni a lapnak, ha eszközt dugnak be (`devicechange`).
- **Háttérszálon rajzolt vászon** ✔ (`transferControlToOffscreen`): a szál közvetlenül abba a képbe rajzol, amelyet a lap mutat, másolás nélkül;
  2D-ben és WebGL-lel is, 60 kocka másodpercenként, akkor is, ha a lap fő szála dolgozik. A háttérszálaknak van `requestAnimationFrame`-jük, és
  elrejtett lapnak nem rajzolnak.
- **Egy futó példány** ✔ (`os/bell.rs`): a másodszor indított program (vagy egy másik programból megnyitott hivatkozás) a futó ablakban nyit
  lapot, és kilép. Eddig külön példány indult, amely nem mentette a sütiket. A webhelyek folyamatai ezt az utat nem érik el (önellenőrzés).
- **A figyelést jelző pont** ✔ eltűnik a fülről, amint a lap már nem hall és nem lát, vagy ha nem is volt mikrofon.

### 21. A felület teljessége (0.29.0)
A Chromiummal elemenként összevetve (név, hely, hibaüzenet), nem becsléssel.
- **Elemek a helyükön** ✔: a mindhárom nagy böngészőben meglévő tagokból 485 hiányzott vagy rossz helyen volt, 13 maradt. Azok mögé működés
  kellene, ezért üresen nem kerültek be: SVG-animációk (`<animate>`), WebGPU, a `marquee` mozgása, `ariaNotify`, `pushManager`.
- **Szkriptből adott betűkészletek** ✔ (`FontFace`, `document.fonts`): valódi betöltéssel, állapotokkal és eseményekkel.
- **Belső ellenőrzések** ✔: egy osztály lekérdezői és műveletei idegen objektumon `TypeError`-t dobnak. 1103 helyen nem tették, most a mérésben
  egy sem. A motor végzi (`Op::Own`, `Vm::belongs`), kb. 5 ns alatt; az egyszerű mezőket hívás nélkül olvassa (`Vm::field`).
- **WebTransport** ✔ (`transport.rs`, `script/way.js`): adatfolyamok és csomagok saját HTTP/3-kapcsolaton, a böngésző folyamatán át. Idegen
  kiszolgálóval (aioquic) próbálva; az eltérések a Chromiumtól: nagyobb a bejövő csomagok sora, és a leállítás kódja 32 bites.
- **Kulccsal nyíló videó** ✔ (EME, `media/locks.rs`, `script/keys.js`): a szabvány által minden böngészőtől elvárt „Clear Key”, MP4-ben mind a
  négy móddal (cenc, cbcs, cens, cbc1) és WebM-ben, változó kulcsokkal. Más cég zárt védelme (Widevine) nincs, és nem is tettetjük.
- **Bemutatkozás Firefoxként** ✔ próbaként, alapból kikapcsolva (`fastshark://settings`): az `user-agent` és a vele összefüggő `navigator`-értékek.
- **Hátravan:** a `Node` közös lekérdezői az `Attr` objektumain hibát dobnak, ha a prototípusról hívják őket.

### 22. Webes felületek és megjelenítés (0.30.0)
- **Mozgó rajzok** ✔ (`svg/timed.rs`): az SVG saját animációi (`<animate>`, `<animateTransform>`, `<animateMotion>`, `<set>`), oldalban és képfájlban
  is, kezdés, ismétlés, lépcsők és szkriptből irányítás. Ami nem látszik, az nem dolgozik.
- **Értesítések** ✔ (`script/notes.rs`, `shell/notes.rs`): oldalaktól és háttérszolgáltatóktól, a felhasználó engedélyével. Windowson valódi rendszerüzenet;
  a döntések a `fastshark://data` lapon törölhetők.
- **Beszédből szöveg** ✔ (`SpeechRecognition`, `os/hearing.rs`): a Windows helyben futó felismerőjével, semmi nem hagyja el a gépet. Csak azon a nyelven
  megy, amelyikhez a Windowsban van felismerő; magyarhoz többnyire nincs, ilyenkor az oldal ezt a hibát kapja (`language-not-supported`).
- **Nézetváltás** ✔ (`startViewTransition`, `layout/views.rs`, `script/views.js`): valódi áttűnés a régi és az új oldal között, a saját nevet kapott részek
  külön mozognak, a `::view-transition-*` részeket az oldal stílusai és animációi elérik (`view-transition-class` is). A képek nem bitképek, hanem a kész
  elrendezések darabjai: nagyítva is élesek, és az új oldal közben élő marad.
- **Képletek** ✔ (MathML Core, `layout/math.rs`, `formula.rs`): törtek, gyökök, kitevők, összegek, mátrixok, nyújtott zárójelek a betűkészlet matematikai
  táblájából (Windowson Cambria Math), 1000 képlet kb. 0,1 s.
- **Első sor** ✔ (`::first-line`), **útvonal-alakzatok** ✔ (`offset-path`: `rect()`, `circle()`, `ray()`, dobozok), **futó szöveg** ✔ (`<marquee>`).
- **Színes betűk II.** ✔ (`colored.rs`): a COLR 1 rajzai színátmenetekkel, rétegekkel (a Windows 11 emojijai is ilyenek), és az oldal saját
  emoji-betűkészlete is számít.
- **Gyorsabb festés**: az áttetsző rétegek kb. négyszer gyorsabbak (AVX2, újrahasznált rétegek), ezt minden elhalványulás megérzi.
- **Mellékesen javított régi hibák**: szöveg kijelölése eltolt dobozokban (pl. középre tolt ablakokban) rossz helyre számolt; a szkriptből megállított
  CSS-animáció újraindult; az `animation-*: inherit` nem működött; a keverés (`mix-blend-mode`) kiszivárgott a saját dobozából; a
  `stroke-dasharray: 5 5` nem működött.
- **Hátravan:** a háttérből küldött (push) értesítés: ehhez közvetítő kiszolgáló kell, a döntés a felhasználóé. Az oldalak közötti
  (`@view-transition`) váltás.

### 23. Lapozás és vizsgáló (0.31.0)
- **Lapozós oldalak** ✔ (YouTube Shorts; `layout/snap.rs`, `shell/glide.rs`: `Turn`): a `scroll-snap-stop: always` számít, tehát egy mozdulat egy lapot
  visz, akármilyen gyors a görgő. A touchpad kifutása nem új mozdulat, egy újabb húzás igen. Korábban egy lépés visszacsúszott, sok lépés videókat ugrott át,
  és a YouTube a köztes videókat is betöltötte.
- **Vizsgáló** ✔ (F12, Ctrl+Shift+I, J, C, vagy jobb gomb: „Vizsgálat”): az oldal alatt, állítható magassággal.
  - Elemek: a teljes fa (zárt árnyékfák is), élő változásokkal; kettős kattintásra átírható szöveg és tulajdonság, törlés, keresés szövegre vagy
    szelektorra, kiválasztás egérrel, kiemelés az oldalon.
  - Stílusok: az elemre illő szabályok az eredeti szövegükkel és erősségük sorrendjében (`css/written.rs`; a YouTube 3,8 MB-os stíluslapjában 43 ms),
    áthúzva az, ami nem érvényesül vagy ismeretlen; az elem saját stílusa szerkeszthető; számított értékek, méretek.
  - Konzol: üzenetek (a megnyitás előttiek is), parancsok `await`, `$0`, `$_`, `$()`, `$$()` segítségével. Hálózat: cím, mód, állapot, méret, idő; a szkriptek
    kéréseinek fejlécei. Tárolás: `localStorage`, `sessionStorage`, sütik.
  - Felépítés: a felület egy saját lap (`fastshark://tools`, `tools.html`) a maga folyamatában; a vizsgált oldal folyamatában csak a megnyitás után töltődik be a
    válaszoló rész (`script/tools.js`). A kettő között szöveg megy át a böngészőn (`app/tools.rs`), amelyből a felület semmit nem futtat.
  - Hátravan: töréspontok és lépésenkénti futtatás, a keretek (`iframe`) belseje, a szabályok szerkesztése, teljesítménymérés, válaszok tartalma.

### 24. Kevesebb memória (0.32.0)
- **Mérések** (Linux, 1180 × 800, a webhely folyamatának saját memóriája, 0.31.0 → 0.32.0):

  | | előtte | utána |
  | --- | ---: | ---: |
  | A YouTube három nagy szkriptje és stíluslapja egy helyi lapon, a teljes folyamat | 190 MB | 147 MB, egy perc után kb. 137 MB |
  | 1080p60 film 70 MB-os adattal, lejátszás közben | 159–162 MB | 113–123 MB |
  | Twitch kezdőlap | 252 MB | 216 MB |
  | Steam kezdőlap | 163 MB | 146 MB |
  | Reddit | 152 MB | 146 MB |

  Az élő YouTube-lejátszást innen nem lehet végigmérni (robotellenőrzés); a lejátszóoldal videó nélkül 90 másodperc alatt
  342-ről 369 MB-ra nőtt, egy félkész változattal 302 MB körül megállt. A sebesség nem változott.
- **Szemét lejátszás közben** ✔: eddig csak 5 másodperc teljes nyugalom után takarított, ami futó videónál sosem jön el. Most legfeljebb 10
  másodpercenként megnézi, megéri-e, és a felszabadult helyet vissza is adja. Az oldal felépülése után a szemét is kevesebb lehet (`heap.rs`: `be_thrifty`).
- **Szkriptek** ✔: a kód egy új szálon, hézagok nélkül áll össze (`Code::moved`), a ritka adatok külön helyre kerültek, a forrásszöveg egy perc után
  tömörítve marad, és csak a kért darabja bomlik ki (`js/src/source.rs`).
- **Stíluslapok** ✔: az egyforma szabályok és nevek közösek, egy tulajdonság 144 helyett 48 bájt. A YouTube lapja 33-ról 15 MB-ra csökkent, és a
  feldolgozása is gyorsabb (250 → 134 ms).
- **Videó, képek, rétegek** ✔: kisebb előretöltés (videóból 64, hangból 8 MB) és a lejátszott rész hamarabb mehet; a kibontott képek kerete az ablakhoz
  igazodik; a rétegek helyét egyenként öregíti.
- **`fastshark://memory`** ✔: külön oszlopban a szkriptek, a videó és az egyéb; a szkriptes lapokat is számolja.
- **`ariaNotify`** ✔: a szöveg a Windows akadálymentességi rendszerén (UI Automation) át jut a képernyőolvasóhoz (`os/reader.rs`); más rendszeren a
  lapok nem is látják a függvényt.
- **YouTube-előnézet** ✔: az egér alatti videó elindul. A csak magassággal és képaránnyal megadott, abszolút helyzetű doboz eddig 0 széles volt.
- Kipróbálva és elvetve: 4 helyett 2–3 beépített mező az objektumokban (3% memória, de a kis objektumok készítése 55%-kal lassabb).

### 25. Még kevesebb memória, és elveszett elemek (0.33.0)
- **Mérések** (Linux, 1180 × 800, 0.32.0 → 0.33.0):

  | | előtte | utána |
  | --- | ---: | ---: |
  | Valódi YouTube-lejátszóoldal, a videó robotellenőrzés miatt nem indult | 302 MB (félkész 0.32.0) | 262 MB |
  | Három YouTube-fül egy folyamatban, egy-egy mérés | 587 MB | 553 MB |
  | Még egy azonos nehéz lap (a YouTube szkriptjei helyben) | 45,7 MB | 36,9 MB |
  | Twitch kezdőlap | 215 MB | 197 MB |

  A processzoridő nem változott. Tisztán objektumokat gyártó ciklusok kb. 5–10%-kal lassabbak, a függvények készítése kb. 10–15%-kal gyorsabb.
- **Mi van külön laponként:** a kód és a forrás közös, de a futó állapot nem lehet az. Egy YouTube-fülön ez félmillió objektum, köztük 200 ezer függvény.
- **Objektumok** ✔ (`js/src/objects.rs`, `slots.rs`): a fej 64 bájt, és csak az kap mellé helyet a mezőinek, aki használja; korábban mindenki 128-at kapott.
- **Függvények** ✔ (`object.rs`: `Family`): ami egy függvényről futás nélkül is kell, 240 helyett 120 bájt.
- **Alakok** ✔ (`heap.rs`: `Next`): a köztes lépcsők hasítótábla nélkül.
- **Kétszer felszabadított elemek** ✔: ha a szemétgyűjtő egy `innerHTML` vagy beszúrás közben futott, egy levett elem helye kétszer került a szabadok közé. Ettől
  az oldal fája körbe érhetett: fagyás, vagy gigabájtokig növő memória. Most futó művelet közben csak feljegyzi őket (`clean_up`).
- **Elveszett várakozók** ✔: a sehol el nem tárolt, még töltődő képek és filmek eseményei elmaradhattak, és a lap örökké várt rájuk.
- **Próba:** `FASTSHARK_GC_ALWAYS=N` minden adandó alkalommal gyűjt, minden N-edik alkalommal mindent; `tests/scripts/collected.js` így is lefut.
- **`fastshark://memory`** ✔: a szkriptek részletesen (objektum, puffer, hosszú szöveg, szemét, kód, forrás).
- Hátravan: a foglaló hézagai (a kis darabok kb. 20%-a), a nevek laponkénti másolata, 16 helyett 8 bájtos értékek.

### 18. A maradék CSS – 14 kész a 16-ból (0.22.0)
A három nagy böngésző közös tulajdonságaiból 16 volt ismeretlen. Csak az számít ismertnek, ami tényleg látszik.
- **Szövegek** ✔: `font-size-adjust`, `text-box` (`-trim`, `-edge`), `text-decoration-inset`, `text-autospace`, `text-combine-upright`, `ruby-align`,
  `math-depth` és `math-style` (a `font-size: math` mérete). A kis jegyzet (`ruby`) már nem emeli meg a sorát, csak a szomszéd soroktól tart távolságot.
- **Színes betűk** ✔: `font-palette` és `@font-palette-values`, a letöltött COLR 0 készletekkel (a COLR 1 a 22. pontban).
- **Kép köré folyó szöveg** ✔: `shape-outside: url()` és `shape-image-threshold`; más webhely képéhez annak engedélye kell.
- **Mozgás** ✔: `animation-composition` (a szkriptek `composite` beállítása is) és `timeline-scope`.
- **Mellékesen javítva**: a betűkészletből hiányzó szóköz, a más készletből pótolt betűk sormagassága, a színes és egyszínű jelek (❤, ☎, 1️⃣) választása.
- A hátralévő kettő (`math-shift`, `view-transition-class`) és a `::first-line` a 22. pontban készült el.

### Ami nem fér bele
**Másolásvédett videó** (Netflix, Disney+): a Widevine engedélyhez kötött, független böngésző ritkán kapja meg, és kerülőutat nem
építünk. **macOS és Linux:** a kód fordítható marad, de kiadás és rendszerfüggő rész csak kérésre készül.

### Végig, minden lépésben
A hivatalos tesztcsomagok (html5lib, Web Platform Tests) fokozatos bevonása, hibakereső bemenetek (fuzzing), és
memóriamérés: ha egy módosítás érezhetően többet fogyaszt, az hiba.

## Őszintén a korlátokról

- A 2–3. lépés belátható munka. A 4–7. lépés nagy: a Servo nevű, szintén Rustban írt motor több mint tíz éve készül
  csapattal, és még mindig nem teljes.
- „Chromium-minőség” minden oldalon nem reális cél. Az igen, hogy a kiválasztott oldalak jól működjenek.
- A nehéz webalkalmazások lassabbak, mint Chrome-ban: a szkriptfordító fiatal, a Chromiumé több mint tizenöt éve készül.
- A Netflix és társai másolásvédelme (Widevine) engedélyhez kötött; független böngésző ritkán kapja meg.

## Ismert hiányok

**YouTube:** a videók kb. egy perc után leállhatnak; az eltérő böngészőnév javítása (0.12.4) nem volt elég, az ok nem biztos (9/l).

**Megjelenítés:** a nagyon hosszú, szkript nélküli oldalak a `:hover`-t nem követik.

**Videó és hang:** hardveres dekóder nélküli gépen 4K-s és 60 képes 1440p-s filmet nem kér a YouTube-tól. Zárt
védelmű (Widevine) tartalmat nem játszik le. A képernyőt lejátszás közben csak Windowson tartja ébren.

**Kezelés:** a letöltés a böngésző újraindítása után nem folytatható.

**Szkriptek:** OpenGL 4.3 nélkül a WebGL lassú és csak 1-es, nincs WebGPU, WasmGC, és a
felugró ablak dokumentuma nem érhető el közvetlenül; más webhelyről engedéllyel (`crossorigin`) kért kép is lezárja a rajzvásznat; az `Intl`
csak angolul és magyarul pontos. A nagyon nagy (10 MB feletti) WebAssembly-programok lassan
indulnak: kell egy gyors első fordítási fokozat.