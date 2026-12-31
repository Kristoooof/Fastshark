//! Fastshark: a small browser on its own engine.

// No console window next to the browser on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod capture;
mod chrome;
#[cfg_attr(not(windows), allow(dead_code))]
mod dx;
mod echo;
mod film;
mod frames;
mod freeze;
mod glide;
mod gpu;
mod headless;
mod history;
mod internal;
mod keys;
mod menu;
mod notes;
mod os;
mod pads;
mod picker;
mod prefs;
mod profile;
mod proto;
mod share;
mod shared;
mod site;
mod sites;
mod small;
mod sound;
#[cfg(any(windows, test))]
mod speech;
mod tab;
mod wire;

#[global_allocator]
static MEMORY: fastshark_engine::media::blocks::Blocks = fastshark_engine::media::blocks::Blocks;

use fastshark_engine::{Engine, Url};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// Decoded pixels kept for all tabs together.
const IMAGE_BUDGET: usize = 64 << 20;

const HELP: &str = "\
Fastshark – kis memóriaigényű böngésző saját motorral

Használat:
  fastshark [CÍM]                            megnyitás ablakban
  fastshark --screenshot KÉP.png CÍM         oldal kirajzolása képfájlba, ablak nélkül
  fastshark --bench-tabs N CÍM...            N fül megnyitása és a memória mérése
  fastshark --self-test                      a webhelyek elszigetelésének próbája
  fastshark --video-report                   mit tud a gép videóegysége, részletesen

Kapcsolók:
  --width N, --height N    az oldal mérete CSS-képpontban (1280 × 800)
  --scale N                képpontsűrűség (1)
  --profile MAPPA          a sütik, könyvjelzők és a gyorsítótár helye; enélkül a program melletti
                           fastshark-adatok mappa, ha van ilyen
  --fake-devices           próbához: kérdés nélkül sípoló mikrofon és mozgó kép
  --isolate                méréskor minden fül külön folyamat, és nem osztoznak semmin
  --console                kiírja, amit az oldal szkriptjei üzennek
  --dark                   sötét oldalakat kér, ahol van ilyen
  --no-js                  szkriptek nélkül
  --no-hardware            a videókat mindig a saját dekóderek játsszák le, nem a videókártya
  --compat                 ismert böngészőhöz hasonlóként mutatkozik be; akkor is, ha a program
                           fájlnevében benne van, hogy kompat
  --wait MP                képernyőkép előtt ennyi nyugalmat vár a betöltés után (0,4)
  --freeze-after MP        ennyi idő után fagy le a háttérben lévő lap (600)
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
    profile: Option<PathBuf>,
    isolate: bool,
    self_test: bool,
    video_report: bool,
    compatible: bool,
    console: bool,
    no_hardware: bool,
    no_scripts: bool,
    wait: Option<f32>,
    freeze_after: Option<f32>,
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
            "--freeze-after" => a.freeze_after = Some(number(value()?)?),
            "--exit-after" => a.exit_after = Some(number(value()?)?),
            "--profile" => a.profile = Some(value()?.into()),
            "--isolate" => a.isolate = true,
            "--fake-devices" => capture::pretend(),
            "--self-test" => a.self_test = true,
            "--video-report" => a.video_report = true,
            "--console" => a.console = true,
            "--dark" => fastshark_engine::css::color::prefer_dark(true),
            "--no-hardware" => a.no_hardware = true,
            "--compat" => a.compatible = true,
            "--wait" => a.wait = Some(number(value()?)?),
            "--no-js" => a.no_scripts = true,
            s if s.starts_with("--") => return Err(format!("ismeretlen kapcsoló: {s}")),
            _ => a.urls.push(arg),
        }
    }
    Ok(Some(a))
}

/// `hu-HU` → `hu-HU,hu;q=0.9,en;q=0.8`
fn accept_language(locale: &str) -> String {
    let locale: String = locale
        .chars()
        .map_while(|c| match c {
            '_' => Some('-'),
            c if c.is_ascii_alphanumeric() || c == '-' => Some(c),
            _ => None,
        })
        .collect();
    let short = locale.split('-').next().unwrap_or_default();
    match short {
        "" | "C" | "POSIX" => "en".into(),
        _ if short == locale => format!("{locale},en;q=0.8"),
        "en" => format!("{locale},en;q=0.9"),
        _ => format!("{locale},{short};q=0.9,en;q=0.8"),
    }
}

fn run() -> Result<(), String> {
    let Some(args) = parse_args()? else { return Ok(()) };
    let name = std::env::current_exe().ok().and_then(|p| Some(p.file_stem()?.to_string_lossy().to_lowercase()));
    if args.compatible || name.is_some_and(|n| n.contains("kompat")) {
        // SAFETY: no other thread is running yet.
        unsafe { std::env::set_var(fastshark_engine::net::COMPATIBLE, "1") };
    }
    if args.no_hardware {
        // SAFETY: as above.
        unsafe { std::env::set_var("FASTSHARK_FILM", "0") };
    }
    let is_window = !args.video_report && !args.self_test && args.screenshot.is_none() && args.bench.is_none();
    let dir = args.profile.clone().or_else(profile::Profile::default_dir).filter(|_| is_window);
    let urls: Vec<Url> = args.urls.iter().map(|u| internal::address_to_url(u, &Default::default())).collect();
    // Another one that works alone is only for tests.
    if let Some(d) =
        dir.as_ref().filter(|d| !args.isolate && args.exit_after.is_none() && profile::Profile::is_taken(d))
    {
        let all: Vec<&str> = urls.iter().map(Url::as_str).collect();
        if os::ring(d, &all.join("\n")) {
            return Ok(());
        }
    }
    if dir.as_ref().is_some_and(|d| profile::Profile::prefs_in(d).borrowed) {
        // SAFETY: as above.
        unsafe { std::env::set_var(fastshark_engine::net::COMPATIBLE, fastshark_engine::net::OTHER) };
    }
    let mut engine = Engine::new(IMAGE_BUDGET);
    engine.net.language = sys_locale::get_locale().map(|l| accept_language(&l));
    engine.speech = os::speech();
    let page = headless::Options {
        width: args.width.unwrap_or(1280.0),
        height: args.height.unwrap_or(800.0),
        scale: args.scale.unwrap_or(1.0),
        console: args.console,
        no_scripts: args.no_scripts,
        isolate: args.isolate,
        patience: (args.wait.unwrap_or(0.4) * 1000.0) as u64,
    };
    if args.video_report {
        println!("{}", film::report());
        return Ok(());
    }
    if args.self_test {
        return headless::self_test(engine, &page);
    }
    if args.screenshot.is_some() || args.bench.is_some() {
        if urls.is_empty() {
            return Err("hiányzik a megnyitandó cím".into());
        }
        // Only if asked for: measurements must not depend on earlier ones.
        let _kept = args.profile.map(|d| profile::Profile::open(d, &mut engine)).transpose()?;
        return match (args.screenshot, args.bench) {
            (Some(path), _) => headless::screenshot(engine, &urls[0], &path, &page),
            (_, n) => headless::bench(engine, &urls, n.unwrap_or(1).max(1), &page),
        };
    }
    if let Some(d) = &dir {
        notes::open(d);
    }
    let opened = dir.map(|d| profile::Profile::open(d, &mut engine));
    let profile = opened.unwrap_or_else(|| Ok(Default::default())).unwrap_or_else(|e| {
        // Browsing still works, it just will not be remembered.
        eprintln!("fastshark: a profil nem nyitható meg: {e}");
        Default::default()
    });
    let settings = sites::Settings { isolate: args.isolate, console: false, patient: false };
    let freeze_after = args.freeze_after.map(Duration::from_secs_f32);
    app::run(engine, settings, profile, urls, freeze_after, args.exit_after)
}

fn main() -> ExitCode {
    os::save_memory();
    fastshark_engine::media::blocks::save_memory();
    let is_for = |r: os::Role| std::env::args_os().nth(1).is_some_and(|a| a == r.argument());
    if is_for(os::Role::Site) {
        return site::main();
    }
    if is_for(os::Role::Film) {
        return film::main();
    }
    if is_for(os::Role::Gpu(0)) {
        return gpu::main();
    }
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

#[cfg(test)]
mod tests {
    use super::accept_language;

    #[test]
    fn languages() {
        assert_eq!(accept_language("hu-HU"), "hu-HU,hu;q=0.9,en;q=0.8");
        assert_eq!(accept_language("hu_HU.UTF-8"), "hu-HU,hu;q=0.9,en;q=0.8");
        assert_eq!(accept_language("en-US"), "en-US,en;q=0.9");
        assert_eq!(accept_language("C"), "en");
    }
}
