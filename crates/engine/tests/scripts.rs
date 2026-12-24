//! Scripts in pages, compared with what Chromium printed for the same files.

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
    let engine = Arc::new(Engine::new(1 << 20));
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

/// Thousands of random changes; `verify` compares every layout with one made
/// from the start.
#[test]
fn partial_layout() {
    let out = console(
        r#"<!doctype html><style>
        .a{display:flex;gap:5px}.b{float:left;width:30%}.c{position:absolute;left:5px}.d{display:none}
        .e{color:red;font-size:1.5em}.f::before{content:counter(x) "!";counter-increment:x}.g{position:relative;width:50%}
        .h{display:inline-block;padding:3px}.i{overflow:auto;height:50px}.j{display:grid;grid-template-columns:1fr 2fr}
        p + p{margin-top:9px}li:nth-child(odd){padding-left:7px}.a > .e{flex:1}[data-q]{border:2px solid}.k:hover{margin:4px}
        div:empty{height:4px}.l{transform:scale(.5)}</style><body><div id=r></div><script>
        let seed = 7;
        const rnd = n => (seed = (seed * 1103515245 + 12345) % 2147483648, Math.floor(seed / 65536) % n);
        const root = document.getElementById('r'), tags = ['div', 'p', 'span', 'ul', 'li', 'b', 'table', 'tr', 'td', 'input', 'button', 'ol'];
        const pick = () => { const all = root.querySelectorAll('*'); return all.length ? all[rnd(all.length)] : root; };
        const steps = [
            () => { const e = document.createElement(tags[rnd(tags.length)]); e.textContent = 'word '.repeat(rnd(9)); const p = rnd(4) ? pick() : root; p.insertBefore(e, p.childNodes[rnd(p.childNodes.length + 1)] || null); },
            () => { pick().className = [...'abcdefghijkl'].filter(() => !rnd(5)).join(' '); },
            () => { pick().classList.toggle('abcdefghijkl'[rnd(12)]); },
            () => { pick().style.width = rnd(300) + 'px'; },
            () => { pick().style.cssText = ['', 'margin:3px', 'display:block', 'font-size:20px', 'padding:1em'][rnd(5)]; },
            () => { const e = pick(); if (e !== root && !rnd(3)) e.remove(); },
            () => { const e = pick(), p = pick(); if (e !== root && !e.contains(p)) p.appendChild(e); },
            () => { pick().toggleAttribute('data-q'); },
            () => { const t = pick().firstChild; if (t && t.nodeType === 3) t.data = 'other '.repeat(rnd(20)); },
            () => { const e = pick(); if ('value' in e) { e.value = 'typed ' + rnd(100); e.focus(); } },
            () => { pick().insertAdjacentHTML('beforeend', '<p>a<b>b</b><p class=e>c'); },
        ];
        for (let i = 0; i < 1200; i++) {
            steps[rnd(steps.length)]();
            if (root.querySelectorAll('*').length > 120) root.children[rnd(root.children.length)].remove();
            if (!rnd(2)) root.offsetHeight;
        }
        console.log(root.querySelectorAll('*').length > 5);
        console.log('finished');</script>"#,
    );
    assert_eq!(out, ["true"]);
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
