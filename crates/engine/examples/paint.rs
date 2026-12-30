//! How long drawing takes: `paint SECONDS ADDRESS…`. Lets the scripts of each
//! page run for a while, then draws the window again and again. `CLIP=x,y,w,h`
//! draws only that, `REST=ms` waits before each picture as a real window would.

use fastshark_engine::net::{Kind, Request};
use fastshark_engine::paint::{Ground, Painter, Rect};
use fastshark_engine::script::{self, Input, Output, Setup};
use fastshark_engine::{Engine, Url, View, Viewport, page};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SIZE: (i32, i32) = (2560, 1360);

fn view(engine: &Arc<Engine>, address: &str, time: Duration) -> Result<View, String> {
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
    let page = page::from_html(engine, &r.url, &String::from_utf8_lossy(&r.body));
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let viewport = Viewport { width: SIZE.0 as f32, height: SIZE.1 as f32 };
    let setup = Setup {
        tab: 0,
        viewport,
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
    let script = script::start(engine.clone(), page, setup, Arc::new(sink)).ok_or("no thread")?;
    script.send(Input::Settled);
    let (start, mut last) = (Instant::now(), None);
    while let Some(left) = time.checked_sub(start.elapsed()) {
        if let Ok(Output::View(v, _)) = rx.recv_timeout(left) {
            v.page.load_resources(engine, viewport, &v.state, || {});
            script.send(Input::Resources);
            last = Some(v);
        }
    }
    last.ok_or("nothing to see".into())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let time = Duration::from_secs(args.next().and_then(|a| a.parse().ok()).unwrap_or(5));
    for a in args {
        let engine = Engine::new(256 << 20).shared();
        let v = match view(&engine, &a, time) {
            Ok(v) => v,
            Err(e) => {
                println!("{a}: {e}");
                continue;
            }
        };
        let scrolls = Default::default();
        let (fonts, images, layout) = (&engine.fonts, &engine.images, &v.layout);
        let painter = Painter { fonts, images, layout, scale: 1.0, scrolls: &scrolls, stash: None };
        let mut pixels = vec![0; (SIZE.0 * SIZE.1) as usize];
        let mut show = |name: &str, clip: Rect| {
            let mut times: Vec<f64> = Vec::new();
            let rest: Option<u64> = std::env::var("REST").ok().and_then(|r| r.parse().ok());
            for _ in 0..if rest.is_some() { 11 } else { 100 } {
                rest.iter().for_each(|ms| std::thread::sleep(Duration::from_millis(*ms)));
                let t = Instant::now();
                painter.page_at_once(&mut pixels, SIZE, 0.0, clip, Ground::White);
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            println!("{name:>8}: {:.2} ms, at best {:.2}", times[times.len() / 2], times[0]);
        };
        println!("{a}");
        if let Ok(clip) = std::env::var("CLIP") {
            let n: Vec<i32> = clip.split(',').filter_map(|n| n.parse().ok()).collect();
            if let [x, y, w, h] = n[..] {
                show("clip", Rect::new(x, y, w, h));
                continue;
            }
        }
        show("window", Rect::new(0, 0, SIZE.0, SIZE.1));
        show("strip", Rect::new(0, 0, SIZE.0, 60));
        show("small", Rect::new(200, 200, 200, 200));
    }
}
