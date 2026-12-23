//! Fastshark: a small browser on its own engine.

// No console window next to the browser on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod chrome;
mod headless;
mod internal;
mod tab;

use fastshark_engine::{Engine, Url};
use std::path::PathBuf;
use std::process::ExitCode;

/// Decoded pixels kept for all tabs together.
const IMAGE_BUDGET: usize = 64 << 20;

const HELP: &str = "\
Fastshark – kis memóriaigényű böngésző saját motorral

Használat:
  fastshark [CÍM]                            megnyitás ablakban
  fastshark --screenshot KÉP.png CÍM         oldal kirajzolása képfájlba, ablak nélkül
  fastshark --bench-tabs N CÍM...            N fül megnyitása és a memória mérése

Kapcsolók:
  --width N, --height N    az oldal mérete CSS-képpontban (1280 × 800)
  --scale N                képpontsűrűség (1)
  --isolate                méréskor a fülek nem osztoznak semmin
  --exit-after MP          az ablak ennyi másodperc után bezárul (teszthez)
  --help, --version";

#[derive(Default)]
struct Args {
    urls: Vec<String>,
    screenshot: Option<PathBuf>,
    bench: Option<usize>,
    width: Option<f32>,
    height: Option<f32>,
    scale: Option<f32>,
    isolate: bool,
    exit_after: Option<f32>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg}: hiányzik az értéke"));
        let number = |v: String| {
            v.parse::<f32>().ok().filter(|n| *n > 0.0 && *n <= 20_000.0).ok_or(format!("{arg}: hibás szám: {v}"))
        };
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(None);
            }
            "--version" | "-V" => {
                println!("Fastshark {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--screenshot" => a.screenshot = Some(value()?.into()),
            "--bench-tabs" => a.bench = Some(number(value()?)? as usize),
            "--width" => a.width = Some(number(value()?)?),
            "--height" => a.height = Some(number(value()?)?),
            "--scale" => a.scale = Some(number(value()?)?.min(8.0)),
            "--exit-after" => a.exit_after = Some(number(value()?)?),
            "--isolate" => a.isolate = true,
            s if s.starts_with("--") => return Err(format!("ismeretlen kapcsoló: {s}")),
            _ => a.urls.push(arg),
        }
    }
    Ok(Some(a))
}

fn run() -> Result<(), String> {
    let Some(args) = parse_args()? else { return Ok(()) };
    let mut engine = Engine::new(IMAGE_BUDGET);
    engine.store.isolate_tabs = args.isolate;
    let urls: Vec<Url> = args.urls.iter().map(|u| internal::address_to_url(u)).collect();
    let page = headless::Options {
        width: args.width.unwrap_or(1280.0),
        height: args.height.unwrap_or(800.0),
        scale: args.scale.unwrap_or(1.0),
    };
    if args.screenshot.is_some() || args.bench.is_some() {
        if urls.is_empty() {
            return Err("hiányzik a megnyitandó cím".into());
        }
        return match (args.screenshot, args.bench) {
            (Some(path), _) => headless::screenshot(&engine, &urls[0], &path, &page),
            (_, n) => headless::bench(&engine, &urls, n.unwrap_or(1).max(1), &page),
        };
    }
    app::run(engine, urls, args.exit_after)
}

fn main() -> ExitCode {
    #[cfg(windows)]
    // SAFETY: plain system call without pointers. It fails harmlessly when the
    // program was not started from a console.
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fastshark: {e}");
            ExitCode::FAILURE
        }
    }
}
