//! Rendering without a window: screenshots and memory measurements.

use crate::internal;
use crate::profile::Profile;
use fastshark_engine::paint::{Canvas, Painter, Rect};
use fastshark_engine::script::{self, Input, Output, Script, Setup};
use fastshark_engine::{Engine, Url, View, Viewport, image};
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Options {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    /// Shows what scripts write to the console.
    pub console: bool,
    pub no_scripts: bool,
    /// Milliseconds without a change after which the page counts as finished.
    pub patience: u64,
}

impl Options {
    fn viewport(&self) -> Viewport {
        Viewport { width: self.width, height: self.height }
    }
    fn pixels(&self) -> Result<(u32, u32), String> {
        let (w, h) = ((self.width * self.scale).round() as u32, (self.height * self.scale).round() as u32);
        if w as u64 * h as u64 > 200_000_000 { Err("túl nagy képméret".into()) } else { Ok((w.max(1), h.max(1))) }
    }
}

/// An opened page. The scripts run as long as this lives.
struct Opened {
    view: View,
    _script: Option<Script>,
}

fn open(engine: &Arc<Engine>, url: &Url, o: &Options) -> Result<Opened, String> {
    let page = internal::open(engine, &Profile::default(), &url.clone().into()).map_err(|e| e.to_string())?;
    let first = page.view(engine, o.viewport(), &Default::default());
    if o.no_scripts || !script::is_needed(&page) {
        page.load_resources(engine, o.viewport(), &Default::default(), || {});
        return Ok(Opened { view: page.view(engine, o.viewport(), &Default::default()), _script: None });
    }
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let sink = move |out| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(out);
        }
    };
    let setup = Setup {
        viewport: o.viewport(),
        scale: o.scale,
        visible: true,
        url: page.url.clone(),
        referrer: None,
        history: 1,
        storage: Default::default(),
        verify: false,
    };
    let script =
        script::start(engine.clone(), page.clone(), setup, Arc::new(sink)).ok_or("nem indul a szkript szála")?;
    page.load_resources(engine, o.viewport(), &Default::default(), || {});
    script.send(Input::Settled);
    let mut view = first;
    // Until the page is loaded and has been quiet for a moment.
    let (start, mut loaded) = (Instant::now(), false);
    loop {
        let wait = Duration::from_millis(if loaded { o.patience } else { 5000 });
        if start.elapsed() > Duration::from_secs(20) {
            break;
        }
        match rx.recv_timeout(wait) {
            Ok(Output::View(v)) => view = v,
            Ok(Output::Loaded) => loaded = true,
            Ok(Output::Log { level, text }) if o.console => println!("[{level}] {text}"),
            Ok(Output::Dialog { kind, text, value, answer }) => {
                if o.console {
                    println!("[{kind:?}] {text}");
                }
                let _ = answer.send(Some(value));
            }
            Ok(Output::Navigate { to, .. }) if o.console => println!("[navigate] {}", to.url),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    if view.is_outdated() {
        view = view.page.view(engine, o.viewport(), &view.state);
    }
    Ok(Opened { view, _script: Some(script) })
}

fn paint(engine: &Engine, view: &View, o: &Options, buffer: &mut [u32], w: u32, h: u32) {
    let mut canvas = Canvas::new(buffer, w, h);
    let scrolls = Default::default();
    let painter = Painter {
        fonts: &engine.fonts,
        images: &engine.images,
        layout: &view.layout,
        scale: o.scale,
        hover: None,
        scrolls: &scrolls,
    };
    painter.page(&mut canvas, 0.0, Rect::new(0, 0, w as i32, h as i32));
}

pub fn screenshot(engine: &Arc<Engine>, url: &Url, path: &Path, o: &Options) -> Result<(), String> {
    let (w, h) = o.pixels()?;
    let start = Instant::now();
    let view = open(engine, url, o)?.view;
    let loaded = start.elapsed();
    let mut buffer = vec![0u32; w as usize * h as usize];
    let start = Instant::now();
    paint(engine, &view, o, &mut buffer, w, h);
    println!(
        "{} – betöltés {loaded:.1?}, rajzolás {:.1?}, oldalmagasság {:.0} px",
        view.page.title,
        start.elapsed(),
        view.layout.height
    );
    let png = image::encode_png(w, h, &buffer)?;
    std::fs::write(path, png).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn rss_mb() -> f64 {
    memory_stats::memory_stats().map_or(0.0, |m| m.physical_mem as f64 / 1048576.0)
}

pub fn bench(engine: &Arc<Engine>, urls: &[Url], n: usize, o: &Options) -> Result<(), String> {
    let (w, h) = o.pixels()?;
    let mut buffer = vec![0u32; w as usize * h as usize];
    println!("indulás után: {:.1} MB", rss_mb());
    let mut tabs = Vec::with_capacity(n);
    for i in 0..n {
        let start = Instant::now();
        let view = open(engine, &urls[i % urls.len()], o)?;
        paint(engine, &view.view, o, &mut buffer, w, h);
        tabs.push(view);
        if i == 0 || i + 1 == n {
            println!("{:>3} fül: {:.1} MB (az utolsó fül {:.1?})", i + 1, rss_mb(), start.elapsed());
        }
    }
    Ok(())
}
