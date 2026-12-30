//! Runs tests of web-platform-tests: `wpt ADDRESS…`, each a page that uses
//! `testharness.js`. Prints what failed, and a summary for every page.

use fastshark_engine::net::{Kind, Request};
use fastshark_engine::script::{self, Input, Output, Setup};
use fastshark_engine::{Engine, Url, Viewport, page};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn run(address: &str) -> Result<Vec<(bool, String)>, String> {
    let engine = Engine::new(64 << 20).shared();
    let url = Url::parse(address).map_err(|e| e.to_string())?;
    let r = Request {
        url: &url,
        kind: Kind::Document,
        referrer: None,
        partition: None,
        post: None,
        reload: true,
        save: false,
    };
    let r = engine.net.get(&r).map_err(|e| e.to_string())?;
    let page = page::from_html(&engine, &r.url, &String::from_utf8_lossy(&r.body));
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url: r.url,
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).ok_or("no thread")?;
    script.send(Input::Settled);
    let (mut out, start, mut log) = (Vec::new(), Instant::now(), String::new());
    while start.elapsed() < Duration::from_secs(30) {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Output::Log { text, .. }) => match text.strip_prefix("WPT ") {
                Some("END") => return Ok(out),
                Some(t) => out.push((t.starts_with("0 "), t[2..].replace('\n', " "))),
                None => log = text,
            },
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let done = out.iter().filter(|r| r.0).count();
    Err(format!("never finished after {done} of {}: {log}", out.len()))
}

fn main() {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let (next, good, bad) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..10 {
            s.spawn(|| {
                while let Some(a) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let name = a.split('/').skip(3).collect::<Vec<_>>().join("/");
                    match run(a) {
                        Ok(r) => {
                            let ok = r.iter().filter(|r| r.0).count();
                            good.fetch_add(ok, Ordering::Relaxed);
                            bad.fetch_add(r.len() - ok, Ordering::Relaxed);
                            let failed: Vec<_> = r.iter().filter(|r| !r.0).map(|r| format!("\n    {}", r.1)).collect();
                            println!("{ok}/{} {name}{}", r.len(), failed.concat());
                        }
                        Err(e) => {
                            bad.fetch_add(1, Ordering::Relaxed);
                            println!("!! {name}: {e}");
                        }
                    }
                }
            });
        }
    });
    println!("== {} / {}", good.load(Ordering::Relaxed), good.load(Ordering::Relaxed) + bad.load(Ordering::Relaxed));
}
