//! Runs a script in a page and looks at what it writes to the console.

use fastshark_engine::script::{self, History, Input, Mouse, MouseKind, Output, Past, Picked, Saved, Setup};
use fastshark_engine::session::{Key, Modifiers};
use fastshark_engine::{Engine, Url, Viewport, page};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// `click X Y`, `type TEXT` or `press KEY`.
fn act(what: &str) -> impl Iterator<Item = Input> + use<> {
    let (how, with) = what.split_once(' ').expect("an action");
    let key = |key: &str, text: Option<String>| {
        let mut modifiers = Modifiers::default();
        let mut key = key;
        while let Some((held, rest)) = key.split_once('+') {
            (modifiers.shift, modifiers.ctrl) =
                (modifiers.shift || held == "Shift", modifiers.ctrl || held == "Control");
            key = rest;
        }
        let k = Key { key: key.into(), code: String::new(), text, repeat: false, modifiers, ask: 0 };
        [Input::Key(k.clone()), Input::KeyUp(k)]
    };
    let all: Vec<Input> = match how {
        "files" | "drop" => {
            let file = |name: &str| Picked {
                name: name.into(),
                kind: "text/plain".into(),
                modified: 1e12,
                bytes: format!("text of {name}").into_bytes(),
            };
            let files = |with: &str| with.split_whitespace().map(file).collect();
            if how == "files" {
                return vec![Input::Chosen(files(with))].into_iter();
            }
            let (place, names) = with.split_once(';').expect("a place");
            let (x, y) = place.split_once(' ').expect("two numbers");
            vec![Input::Dropped(x.parse().expect("x"), y.parse().expect("y"), files(names))]
        }
        "click" | "double" | "triple" | "drag" => {
            let at: Vec<f32> = with.split(' ').map(|n| n.parse().expect("a number")).collect();
            let mouse = |kind, buttons, i: usize, clicks| {
                let modifiers = Default::default();
                Input::Mouse(Mouse { kind, x: at[i], y: at[i + 1], button: 0, buttons, clicks, modifiers })
            };
            let count = 1 + u32::from(how == "double") + 2 * u32::from(how == "triple");
            let end = at.len() - 2;
            let press = |n| {
                [mouse(MouseKind::Down, 1, 0, n), mouse(MouseKind::Move, 1, end, n), mouse(MouseKind::Up, 0, end, n)]
            };
            [mouse(MouseKind::Move, 0, 0, 0)].into_iter().chain((1..=count).flat_map(press)).collect()
        }
        "size" => {
            let (w, h) = with.split_once(' ').expect("two numbers");
            let v = Viewport { width: w.parse().expect("width"), height: h.parse().expect("height") };
            vec![Input::Viewport(v, 1.0)]
        }
        "type" => with.chars().flat_map(|c| key(&c.to_string(), Some(c.to_string()))).collect(),
        _ => key(with, None).into(),
    };
    all.into_iter()
}

/// What a page writes to the console until it says `finished`.
pub fn console(html: &str) -> Vec<String> {
    let engine = Engine::new(1 << 20).shared();
    let url = Url::from_file_path(folder().join("page.html")).expect("path");
    let page = page::from_html(&engine, &url, html);
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let name = "00000000-0000-4000-8000-00000000000";
    let saved = Saved { key: format!("{name}1"), id: format!("{name}2"), data: Vec::new() };
    let mut places = vec![(url.clone(), saved.key.clone())];
    let past = vec![Past { url: url.clone(), saved, same: true }];
    let history = History { length: 1, past, ..History::default() };
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url,
        referrer: None,
        history,
        storage: Default::default(),
        verify: true,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let (mut out, start) = (Vec::new(), Instant::now());
    let mut here = 0;
    while start.elapsed() < Duration::from_secs(60) {
        match rx.recv_timeout(Duration::from_secs(40)) {
            Ok(Output::Log { text, .. }) if text == "finished" => return out,
            // The page wants the user to do something.
            Ok(Output::Log { text, .. }) if text.starts_with("user ") => act(&text[5..]).for_each(|i| script.send(i)),
            Ok(Output::Log { text, .. }) => out.push(text),
            // A small history, as the browser has it.
            Ok(Output::Entry { url, replace, saved, .. }) => {
                places.truncate(here + usize::from(!replace));
                here = places.len();
                places.push((url, saved.key));
            }
            Ok(Output::Go(n)) => {
                if let Some(at) = here.checked_add_signed(n).filter(|at| *at < places.len()) {
                    here = at;
                    let (url, key) = places[at].clone();
                    script.send(Input::Went { url, key });
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    panic!("never finished: {}", out.join("\n"));
}

pub fn compare(name: &str) {
    compare_without(name, &[]);
}

/// `but`: titles that do not count.
pub fn compare_without(name: &str, but: &[&str]) {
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
    assert!(want.contains(" = "), "nothing to compare with");
    let mut wrong = String::new();
    for w in want.lines() {
        let title = w.split(" = ").next().unwrap_or_default();
        if but.contains(&title) {
            continue;
        }
        let g = got.iter().find(|g| g.starts_with(&format!("{title} = ")));
        if g.map(String::as_str) != Some(w) && !g.is_some_and(|g| nearly(g, w)) {
            wrong += &format!("want {w}\n got {}\n", g.map_or("nothing", |g| g));
        }
    }
    let extra: Vec<_> = got.iter().filter(|g| !g.contains(" = ")).cloned().collect();
    assert!(wrong.is_empty(), "\n{wrong}{}", extra.join("\n"));
}

/// Whether only the last digits of broken numbers with three of them differ.
fn nearly(a: &str, b: &str) -> bool {
    let parts = |s: &str| -> Vec<String> { s.split('"').map(Into::into).collect() };
    let (a, b) = (parts(a), parts(b));
    let is_near = |(a, b): (&String, &String)| {
        let number = |s: &str| s.split_once('.').filter(|(_, d)| d.len() >= 3).and_then(|_| s.parse::<f64>().ok());
        a == b || number(a).zip(number(b)).is_some_and(|(a, b)| (a - b).abs() < 0.0025)
    };
    a.len() == b.len() && a.iter().zip(&b).all(is_near)
}
