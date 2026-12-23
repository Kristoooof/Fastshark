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
    let got = console(&html);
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
fn intl() {
    compare("intl");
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
