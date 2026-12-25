//! Scripts in pages, compared with what Chromium printed for the same files.

use fastshark_engine::layout::changes::difference;
use fastshark_engine::paint::{Canvas, Painter, Rect};
use fastshark_engine::script::{self, Input, Output, Setup};
use fastshark_engine::{Engine, Url, Viewport, page};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// What a page writes to the console until it says `finished`.
fn console(html: &str) -> Vec<String> {
    let engine = Engine::new(1 << 20).shared();
    let url = Url::from_file_path(folder().join("page.html")).expect("path");
    let page = page::from_html(&engine, &url, html);
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let setup = Setup {
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url,
        referrer: None,
        history: 1,
        storage: Default::default(),
        verify: true,
        worker: None,
        files: Default::default(),
    };
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let (mut out, start) = (Vec::new(), Instant::now());
    while start.elapsed() < Duration::from_secs(20) {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Output::Log { text, .. }) if text == "finished" => return out,
            Ok(Output::Log { text, .. }) => out.push(text),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    panic!("never finished: {}", out.join("\n"));
}

fn compare(name: &str) {
    let html = format!(
        "<!doctype html><meta charset=utf-8><title>t</title><body><script src=scripts/check.js></script>\
         <script src=scripts/{name}.js></script><script>finish()</script>"
    );
    // Windows puts the drive in front of absolute addresses.
    let url = Url::from_file_path(folder()).expect("path");
    let drive = url.path().split('/').nth(1).filter(|d| d.ends_with(':')).map(|d| format!("/{d}/"));
    let got = console(&html).into_iter().map(|l| drive.as_ref().map_or(l.clone(), |d| l.replace(d, "/")));
    let got: Vec<String> = got.collect();
    let want = std::fs::read_to_string(folder().join(format!("scripts/{name}.txt"))).expect("expectation");
    let mut wrong = String::new();
    for w in want.lines() {
        let title = w.split(" = ").next().unwrap_or_default();
        let g = got.iter().find(|g| g.starts_with(&format!("{title} = ")));
        if g.map(String::as_str) != Some(w) {
            wrong += &format!("want {w}\n got {}\n", g.map_or("nothing", |g| g));
        }
    }
    let extra: Vec<_> = got.iter().filter(|g| !g.contains(" = ")).cloned().collect();
    assert!(wrong.is_empty(), "\n{wrong}{}", extra.join("\n"));
}

#[test]
fn dom() {
    compare("dom");
}
#[test]
fn events() {
    compare("events");
}
#[test]
fn forms() {
    compare("forms");
}
#[test]
fn layout() {
    compare("layout");
}
#[test]
fn web() {
    compare("web");
}
#[test]
fn shadow() {
    compare("shadow");
}
#[test]
fn canvas() {
    compare("canvas");
}
#[test]
fn motion() {
    compare("motion");
}
#[test]
fn threads() {
    compare("threads");
}
#[test]
fn media() {
    compare("media");
}
#[test]
fn intl() {
    compare("intl");
}

/// Sound has to wait for the user.
#[test]
fn no_sound_unasked() {
    let out = console(
        "<!doctype html><video src=media/clip.webm autoplay></video><video src=media/clip.webm autoplay muted></video>\
         <script>const [a, b] = document.querySelectorAll('video');
         b.onplaying = () => a.play().catch(e => { console.log(e.name, a.paused, b.paused); console.log('finished'); });</script>",
    );
    assert_eq!(out, ["NotAllowedError true false"]);
}

/// A page that changes itself at random.
const CHANGES: &str = r#"<!doctype html><style>
        .a{display:flex;gap:5px}.b{float:left;width:30%}.c{position:absolute;left:5px}.d{display:none}
        .e{color:red;font-size:1.5em}.f::before{content:counter(x) "!";counter-increment:x}.g{position:relative;width:50%}
        .h{display:inline-block;padding:3px}.i{overflow:auto;height:50px}.j{display:grid;grid-template-columns:1fr 2fr}
        p + p{margin-top:9px}li:nth-child(odd){padding-left:7px}.m{box-shadow:3px 9px 5px red;opacity:.5}.n{position:sticky;top:0;background:#ff08}
        .o{filter:blur(2px)}.p{position:fixed;top:30px;right:9px;z-index:2;background:#8888}.a > .e{flex:1}[data-q]{border:2px solid}.k:hover{margin:4px}
        div:empty{height:4px}.l{transform:scale(.5)}</style><body><div id=r></div><script>
        let seed = 7;
        const rnd = n => (seed = (seed * 1103515245 + 12345) % 2147483648, Math.floor(seed / 65536) % n);
        const root = document.getElementById('r'), tags = ['div', 'p', 'span', 'ul', 'li', 'b', 'table', 'tr', 'td', 'input', 'button', 'ol'];
        const pick = () => { const all = root.querySelectorAll('*'); return all.length ? all[rnd(all.length)] : root; };
        const steps = [
            () => { const e = document.createElement(tags[rnd(tags.length)]); e.textContent = 'word '.repeat(rnd(9)); const p = rnd(4) ? pick() : root; p.insertBefore(e, p.childNodes[rnd(p.childNodes.length + 1)] || null); },
            () => { pick().className = [...'abcdefghijklmnop'].filter(() => !rnd(5)).join(' '); },
            () => { pick().classList.toggle('abcdefghijklmnop'[rnd(16)]); },
            () => { pick().style.width = rnd(300) + 'px'; },
            () => { pick().style.cssText = ['', 'margin:3px', 'display:block', 'font-size:20px', 'padding:1em'][rnd(5)]; },
            () => { const e = pick(); if (e !== root && !rnd(3)) e.remove(); },
            () => { const e = pick(), p = pick(); if (e !== root && !e.contains(p)) p.appendChild(e); },
            () => { pick().toggleAttribute('data-q'); },
            () => { const t = pick().firstChild; if (t && t.nodeType === 3) t.data = 'other '.repeat(rnd(20)); },
            () => { const e = pick(); if ('value' in e) { e.value = 'typed ' + rnd(100); e.focus(); } },
            () => { pick().insertAdjacentHTML('beforeend', '<p>a<b>b</b><p class=e>c'); },
        ];
        const step = i => {
            steps[rnd(steps.length)]();
            if (root.querySelectorAll('*').length > 120) root.children[rnd(root.children.length)].remove();
            if (!rnd(2)) root.offsetHeight;
        };
        const end = () => { console.log(root.querySelectorAll('*').length > 5); console.log('finished'); };
        PLAY</script>"#;

/// Thousands of random changes; `verify` compares every layout with one made
/// from the start.
#[test]
fn partial_layout() {
    let out = console(&CHANGES.replace("PLAY", "for (let i = 0; i < 1200; i++) step(i); end();"));
    assert_eq!(out, ["true"]);
}

/// Only what changed is drawn again. That must look the same as all of it.
#[test]
fn partial_painting() {
    let engine = Engine::new(1 << 20).shared();
    let url = Url::from_file_path(folder().join("page.html")).expect("path");
    let play = "let i = 0; const go = () => { step(i); if (++i < 400) requestAnimationFrame(go); else end(); }; go();";
    let html = CHANGES.replace("PLAY", play).replace("const seed = 7", "const seed = 9");
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let (width, height, scale) = (400u32, 300u32, 1.25);
    let setup = Setup {
        viewport: Viewport { width: 320.0, height: 240.0 },
        scale,
        visible: true,
        url: url.clone(),
        referrer: None,
        history: 1,
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
    };
    let page = page::from_html(&engine, &url, &html);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine.clone(), page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let scrolls = Default::default();
    let whole = Rect::new(0, 0, width as i32, height as i32);
    let paint = |v: &fastshark_engine::View, pixels: &mut [u32], clip: Rect| {
        let mut canvas = Canvas::new(pixels, width, height);
        canvas.clip = clip;
        let (fonts, images, layout) = (&engine.fonts, &engine.images, &v.layout);
        Painter { fonts, images, layout, scale, hover: None, scrolls: &scrolls }.page(&mut canvas, 11.0, whole);
    };
    let mut pixels = vec![0; (width * height) as usize];
    let (mut last, mut partial): (Option<fastshark_engine::View>, _) = (None, 0);
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("in time") {
            Output::Log { text, .. } if text == "finished" => break,
            Output::View(v, _) => {
                let part = last.as_ref().and_then(|l| difference(&l.layout, &v.layout, 11.0, scale, &scrolls));
                partial += usize::from(part.is_some());
                paint(&v, &mut pixels, part.unwrap_or(whole).intersect(whole));
                let mut fresh = vec![0; pixels.len()];
                paint(&v, &mut fresh, whole);
                let wrong = pixels.iter().zip(&fresh).position(|(a, b)| a != b);
                let place = wrong.map(|i| (i as u32 % width, i as u32 / width));
                assert_eq!(place, None, "{part:?} after {partial}");
                last = Some(v);
            }
            _ => {}
        }
    }
    assert!(partial > 50, "{partial}");
}

/// Scripts that want to break something only break themselves.
#[test]
fn hostile() {
    let out = console(
        r#"<!doctype html><body><script>
        const deep = document.createElement('div'); let d = deep;
        for (let i = 0; i < 20000; i++) d = d.appendChild(document.createElement('b'));
        d.textContent = 'x'; deep.cloneNode(true); deep.outerHTML; deep.querySelectorAll('b b').length;
        console.log(deep.textContent);
        </script><script>
        const many = document.createElement('div'); many.innerHTML = '<i>'.repeat(5000); document.body.append(many); many.offsetHeight;
        const big = '<p>' + 'x'.repeat(1e6); const p = document.createElement('p'); p.innerHTML = big; console.log(p.textContent.length);
        const own = document.createElement('div'); let r = [];
        for (const f of [() => own.appendChild(own), () => { const c = document.createElement('i'); own.append(c); c.append(own); },
            () => document.append(document.createTextNode('x')), () => document.documentElement.remove(), () => document.body,
            () => document.querySelector(':not('.repeat(2000)), () => 'x'.repeat(1e10),
            () => Node.prototype.appendChild.call({}, own), () => Object.getOwnPropertyDescriptor(Node.prototype, 'firstChild').get.call(window),
            () => localStorage.setItem('k', 'x'.repeat(1e7)), () => history.pushState(null, '', 'https://other.com/'),
            () => { own.addEventListener('e', function f() { own.dispatchEvent(new Event('e')); }); own.dispatchEvent(new Event('e')); }])
            try { r.push(String(f())); } catch (e) { r.push(e.name); }
        console.log(r.join());
        </script><script>
        document.write('<body><p id=back>back'); console.log(document.body === null || document.querySelector('#back') === null);
        for (let i = 0; i < 300; i++) setTimeout(() => { throw i }, 0);
        const o = new MutationObserver(() => { document.head && document.head.append('x'); }); o.observe(document, { childList: true, subtree: true });
        new Function('for(;;);').constructor; Object.prototype.get = 5; Array.prototype.push = null; window.dispatchEvent = 1; Event = null; Promise = 3;
        setTimeout(() => console.log('finished'), 50);
        </script>"#,
    );
    let out: Vec<_> = out.into_iter().filter(|l| !l.starts_with("Uncaught")).collect();
    assert_eq!(out[0], "x");
    assert_eq!(out[1], "1000000");
    let names = "HierarchyRequestError,HierarchyRequestError,HierarchyRequestError,undefined,null,SyntaxError,RangeError,TypeError,TypeError,QuotaExceededError,SecurityError";
    assert!(out[2].starts_with(names), "{}", out[2]);
}

/// Changes at random places, after each of which the styles must be the same
/// as if everything had been computed anew (`verify` compares them).
#[test]
fn restyling_finds_everything() {
    let html = r##"<!doctype html><title>t</title><style>
        .a .b { color: red } .a > .c { margin-left: 3px } .b + .c { padding: 2px } .c ~ .d { color: blue }
        .a + .b .d { font-size: 20px } p:first-child { font-weight: bold } p:last-child { width: 50px }
        div:nth-child(2n+1) > .b { border: 1px solid } .d:nth-of-type(2) .a { text-indent: 4px }
        div:empty { height: 7px } .e:empty + p { color: green } section:has(.b) { padding-left: 5px }
        section:has(> .c) .d { letter-spacing: 1px } .a:has(+ .b) { margin-top: 2px } p:has(~ .e) i { color: teal }
        div:not(.a):not(#x) { outline: 1px solid } .c:not(.a .c) { line-height: 2 } :is(.a, .b) + :is(.c, .d) { width: 70px }
        [data-k] { opacity: .5 } [data-k="2"] p { color: pink } [hidden] + p { color: gold } #x { color: navy } #x ~ p { width: 9px }
        .b::before { content: "<" attr(data-t) ">" } .e i::after { content: "e" } .n { display: none } .v { --w: 5px } p { width: var(--w) }
        .d:hover p { color: red } input:checked + p { color: lime } input:disabled ~ p { height: 3px } a[href] p { color: gray }
        </style><body><div id=r></div><script>
        let seed = 7;
        const rnd = n => (seed = seed * 1103515245 + 12345 & 0x7fffffff, (seed >> 8) % n);
        const pick = a => a[rnd(a.length)], names = ['a', 'b', 'c', 'd', 'e', 'n', 'v'];
        const make = depth => {
          const e = document.createElement(pick(['div', 'p', 'section', 'i', 'input', 'a', 'details', 'bdi']));
          for (let i = rnd(3); i > 0; i--) e.classList.add(pick(names));
          if (e.tagName == 'INPUT') { e.type = 'checkbox'; return e }
          if (rnd(3) == 0) e.append('text ' + rnd(9));
          if (depth < 4) for (let i = rnd(4); i > 0; i--) e.append(make(depth + 1));
          return e;
        };
        for (let i = 0; i < 6; i++) r.append(make(0));
        for (let i = 0; i < 700; i++) {
          const all = r.querySelectorAll('*'), e = pick(all), o = pick(all);
          if (!e) { r.append(make(0)); continue }
          switch (rnd(14)) {
            case 0: case 1: case 2: case 3: e.classList.toggle(pick(names)); break;
            case 4: e.className = pick(names) + ' ' + pick(names); break;
            case 5: if (all.length < 400) e.append(make(2)); break;
            case 6: if (all.length > 60) e.remove(); break;
            case 7: if (all.length < 400) e.before(make(3)); break;
            case 8: e.id = e.id ? '' : 'x'; break;
            case 9: e.toggleAttribute('hidden'); e.dataset.k = rnd(3); break;
            case 10: e.dataset.t = rnd(9); delete e.dataset.k; break;
            case 11: if (!e.contains(o) && !o.contains(e) && o.tagName != 'INPUT') o.append(e); break;
            case 12: e.textContent = rnd(2) ? '' : 'new'; break;
            case 13: if (e.tagName == 'INPUT') { rnd(2) ? e.click() : e.disabled = !e.disabled }
              else rnd(2) ? e.toggleAttribute('href') : e.toggleAttribute('open'); break;
          }
          if (rnd(3)) r.offsetHeight;
        }
        console.log(r.offsetHeight > 0);
        finish();
        </script>"##;
    let html = html.replace("finish()", "console.log('finished')");
    assert_eq!(console(&html), ["true"]);
}

/// Nodes that are new and not in the document yet, when somebody measures.
#[test]
fn loose_nodes_do_not_matter() {
    let html = "<!doctype html><title>t</title><style>:has(b) i { color: red }</style><body><p id=p>a</p><script>
        for (let i = 0; i < 600; i++) {
          const e = document.createElement('div');
          p.textContent = i;
          e.attachShadow({ mode: 'open' }).innerHTML = '<b>x</b><slot></slot>';
          if (p.offsetHeight < 1) console.log('no height');
          e.className = 'n' + i;
          if (i % 50 == 0) document.body.append(e);
          if (document.body.offsetHeight < 1) console.log('no height');
        }
        console.log(document.querySelectorAll('div').length);
        console.log('finished');
        </script>";
    assert_eq!(console(html), ["12"]);
}

/// Searching has short cuts, asking a single element has none.
#[test]
fn searching_agrees_with_asking() {
    let html = "<!doctype html><title>t</title><body class='a  b'><div id=x></div><script>
        let seed = 7;
        const random = n => (seed = seed * 48271 % 2147483647) % n;
        const tags = ['div', 'p', 'B', 'svg'], names = ['a', 'b', 'c', 'a b', ' b\\tc ', 'ab', ''];
        const queries = ['.a', '#x', 'p', 'b.a', '.a .b', '.c > p', '#x .a', ':not(.a)', 'p:first-child', '.b + p',
          '*', '.a, .b', '[title]', '.ab:empty', 'div p.c', '[class=\"a b\"]'];
        const all = [document.body];
        let wrong = 0, found = 0;
        for (let i = 0; i < 1500; i++) {
          const at = all[random(all.length)];
          switch (random(6)) {
            case 0: case 1: {
              const e = document.createElement(tags[random(4)]);
              at.append(e); all.push(e); break;
            }
            case 2: at.className = names[random(7)]; break;
            case 3: at.id = random(2) ? 'x' : ''; break;
            case 4: random(2) ? at.toggleAttribute('title') : at.removeAttribute('class'); break;
            case 5: if (at !== document.body && random(3) == 0) at.remove(); break;
          }
          const q = queries[random(queries.length)], root = random(3) ? document : at;
          const right = [...root.getElementsByTagName('*')].filter(e => e.matches(q));
          for (let twice = 0; twice < 2; twice++) {
            const l = [...root.querySelectorAll(q)];
            if (l.length != right.length || l.some((e, i) => e !== right[i])) wrong++;
            if (root.querySelector(q) !== (right[0] ?? null)) wrong++;
          }
          found += right.length;
        }
        console.log(wrong, found > 5000);
        console.log('finished');
        </script>";
    assert_eq!(console(html), ["0 true"]);
}

/// Several threads paint the same picture as one.
#[test]
fn painting_at_once() {
    let engine = Engine::new(1 << 24).shared();
    for name in ["basics", "effects", "rtl", "forms"] {
        let path = format!("{}/../../tests/pages/{name}.html", env!("CARGO_MANIFEST_DIR"));
        let html = std::fs::read_to_string(path).expect("page");
        let url = Url::parse("https://pelda.hu/").expect("url");
        let page = page::from_html(&engine, &url, &html);
        let (w, h) = (1100, 1501);
        let viewport = Viewport { width: w as f32, height: h as f32 };
        let view = page.view(&engine, viewport, &Default::default());
        let painter = Painter {
            fonts: &engine.fonts,
            images: &engine.images,
            layout: &view.layout,
            scale: 1.0,
            hover: None,
            scrolls: &Default::default(),
        };
        let mut one = vec![0u32; w * h];
        painter.page(&mut Canvas::new(&mut one, w as u32, h as u32), 13.0, Rect::new(0, 0, w as i32, h as i32));
        for clip in [Rect::new(0, 0, w as i32, h as i32), Rect::new(70, 201, 900, 1177)] {
            let mut many = one.clone();
            for y in clip.y0..clip.y1 {
                many[y as usize * w..][clip.x0 as usize..clip.x1 as usize].fill(0x12_3456);
            }
            painter.page_at_once(&mut many, (w as i32, h as i32), 13.0, clip);
            let bad = one.iter().zip(&many).position(|(a, b)| a != b);
            assert_eq!(bad.map(|i| (i % w, i / w)), None, "{name} {clip:?}");
        }
    }
}
