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
