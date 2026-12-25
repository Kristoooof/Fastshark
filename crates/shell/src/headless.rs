//! Without a window: screenshots, memory measurements and the test of the
//! walls between sites. Pages run in the same processes as in the window.

use crate::internal;
use crate::os;
use crate::profile::Profile;
use crate::proto::{Look, Open, TabEvent, TabInput, ToBrowser, ToSite};
use crate::sites::{Event, Screen, Settings, Site, Sites, What};
use fastshark_engine::paint::Rect;
use fastshark_engine::{Engine, Error, Url, Viewport, image, page};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub struct Options {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    /// Shows what scripts write to the console.
    pub console: bool,
    pub no_scripts: bool,
    /// Every tab gets its own process.
    pub isolate: bool,
    /// Milliseconds without a change after which the page counts as finished.
    pub patience: u64,
}

impl Options {
    fn pixels(&self) -> Result<(u32, u32), String> {
        let (w, h) = ((self.width * self.scale).round() as u32, (self.height * self.scale).round() as u32);
        if w as u64 * h as u64 > 200_000_000 { Err("túl nagy képméret".into()) } else { Ok((w.max(1), h.max(1))) }
    }
}

struct Tab {
    id: u64,
    site: Arc<Site>,
    look: Look,
}

struct Browser {
    sites: Sites,
    events: Receiver<Event>,
    screen: Screen,
    next: u64,
}

impl Browser {
    fn new(engine: Engine, o: &Options) -> Browser {
        let (tx, events) = channel();
        let tx = Mutex::new(tx);
        let sink = move |e| {
            let _ = tx.lock().unwrap_or_else(PoisonError::into_inner).send(e);
        };
        let settings = Settings { isolate: o.isolate, console: o.console, patient: true };
        let sites = Sites::new(Arc::new(engine), settings, Arc::new(sink));
        Browser { sites, events, screen: Screen::default(), next: 0 }
    }

    /// Opens a page and waits until it is loaded and has been quiet for a
    /// moment.
    fn open(&mut self, url: &Url, o: &Options) -> Result<Tab, String> {
        self.next += 1;
        let id = self.next;
        let (w, h) = o.pixels()?;
        let document = match internal::fetch(&self.sites, &Profile::default(), &url.clone().into()) {
            Ok(d) => d,
            Err(Error::Failed(why)) => return Err(why),
            Err(e) => internal::written(url, page::error_html(url, &e.to_string())),
        };
        let site = self.sites.get(&document.url, id)?;
        self.screen.give_to(Some(&site), w, h);
        let open = Open {
            tab: id,
            doc: 1,
            url: document.url,
            posted: false,
            status: document.status,
            content_type: document.content_type,
            body: document.body,
            viewport: Viewport { width: o.width, height: o.height },
            scale: o.scale,
            visible: true,
            scroll: 0.0,
            referrer: None,
            history: 1,
            scripts: !o.no_scripts,
            kept: Default::default(),
        };
        self.sites.open(&site, open);
        let mut tab = Tab { id, site, look: Look::default() };
        self.wait(&mut tab, o)?;
        Ok(tab)
    }

    fn wait(&mut self, tab: &mut Tab, o: &Options) -> Result<(), String> {
        let (start, mut loaded, mut scripted) = (Instant::now(), false, false);
        // Animations may go on for ever: only so much time for pictures alone.
        let mut last = Instant::now();
        let enough = Duration::from_millis(o.patience * 4 + 500);
        while start.elapsed() < Duration::from_secs(20) {
            let wait = match (loaded, scripted) {
                (false, _) => Duration::from_secs(20).saturating_sub(start.elapsed()),
                (true, true) => Duration::from_millis(o.patience),
                // Nothing moves by itself, only the last picture may be missing.
                (true, false) if self.screen.of(tab.id, 1).is_some() => Duration::from_millis(30),
                (true, false) => Duration::from_secs(5),
            };
            let Ok(e) = self.events.recv_timeout(wait) else { break };
            let m = match e.what {
                What::Gone if e.site == tab.site.id => return Err("az oldal folyamata összeomlott".into()),
                What::Message(m, _ticket) if e.site == tab.site.id => *m,
                _ => continue,
            };
            match m {
                ToBrowser::Frame { tab: id, doc, buffer, half, .. } => {
                    self.screen.frame(e.site, id, doc, buffer, half);
                    if loaded && last.elapsed() > enough {
                        break;
                    }
                    continue;
                }
                ToBrowser::Look { tab: id, look, .. } if id == tab.id => {
                    tab.look = look;
                    continue;
                }
                ToBrowser::Event { tab: id, event, .. } if id == tab.id => match event {
                    TabEvent::Opened { scripted: s } => scripted = s,
                    TabEvent::Loaded => loaded = true,
                    TabEvent::Fullscreen(on) => tab.site.tab(tab.id, TabInput::Fullscreen(on)),
                    TabEvent::Log { level, text } => println!("[{level}] {text}"),
                    TabEvent::Dialog { id, kind, text, value } => {
                        if o.console {
                            println!("[{kind:?}] {text}");
                        }
                        tab.site.tab(tab.id, TabInput::Answer { id, value: Some(value) });
                    }
                    TabEvent::Navigate { url, .. } if o.console => println!("[navigate] {url}"),
                    _ => {}
                },
                _ => {}
            }
            last = Instant::now();
        }
        Ok(())
    }

    fn picture(&self, tab: &Tab, w: u32, h: u32) -> Option<Vec<u32>> {
        let mut pixels = vec![0u32; w as usize * h as usize];
        let (p, half) = self.screen.of(tab.id, 1)?;
        p.copy(half, &mut pixels, w as usize, Rect::new(0, 0, w as i32, h as i32));
        Some(pixels)
    }

    fn mb(&self) -> f64 {
        self.sites.memory() as f64 / 1_048_576.0
    }
}

pub fn screenshot(engine: Engine, url: &Url, path: &Path, o: &Options) -> Result<(), String> {
    let (w, h) = o.pixels()?;
    let start = Instant::now();
    let mut b = Browser::new(engine, o);
    let tab = b.open(url, o)?;
    let pixels = b.picture(&tab, w, h).ok_or("az oldal nem rajzolt ki semmit")?;
    println!("{} – {:.1?}, oldalmagasság {:.0} px", tab.look.title, start.elapsed(), tab.look.height);
    let png = image::encode_png(w, h, &pixels)?;
    std::fs::write(path, png).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn bench(engine: Engine, urls: &[Url], n: usize, o: &Options) -> Result<(), String> {
    let mut b = Browser::new(engine, o);
    println!("indulás után: {:.1} MB", b.mb());
    let mut tabs = Vec::with_capacity(n);
    for i in 0..n {
        let start = Instant::now();
        let tab = b.open(&urls[i % urls.len()], o)?;
        let took = start.elapsed();
        if i == 0 || i + 1 == n {
            let processes = b.sites.live().len();
            println!("{:>3} fül: {:.1} MB, {processes} webhelyfolyamat (az utolsó fül {took:.1?})", i + 1, b.mb());
        }
        // Like a tab in the background.
        tab.site.tab(tab.id, TabInput::Visible(false));
        tabs.push(tab);
    }
    Ok(())
}

/// A tiny web server for the test: the same page for every request.
fn serve() -> std::io::Result<u16> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let port = l.local_addr()?.port();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
            let mut request = [0; 2048];
            let _ = s.read(&mut request);
            let body = "<!doctype html><title>Próba</title><body style='background:#0a0'><p id=p>0</p>\
                <script>let n = 0; onclick = () => { document.body.style.background = '#00a'; \
                document.title = 'Él ' + ++n + ' ' + (document.cookie = 'k=1', document.cookie) }</script>";
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Ok(port)
}

/// What `try_escape` says when scripts can be turned into machine code.
pub const CODE: &str = "gépi kód a szkriptekből";

/// Tries whether the walls hold: a crash takes only its own site along, and a
/// process that a page has taken over cannot reach anything.
pub fn self_test(engine: Engine, o: &Options) -> Result<(), String> {
    let port = serve().map_err(|e| e.to_string())?;
    let mut b = Browser::new(engine, o);
    let url = |host: &str| Url::parse(&format!("http://{host}:{port}/")).map_err(|e| e.to_string());
    let (one, other) = (url("127.0.0.1")?, url("localhost")?);
    let mut failed = 0;
    let mut check = |what: &str, ok: bool| {
        println!("{} {what}", if ok { "[ok]  " } else { "[HIBA]" });
        failed += u32::from(!ok);
    };

    let mut first = b.open(&one, o)?;
    let second = b.open(&one, o)?;
    let victim = b.open(&other, o)?;
    check("egy webhely két lapja egy folyamatban van", first.site.id == second.site.id);
    check("két webhely két folyamatban van", first.site.id != victim.site.id);
    check(
        "mindkettő más, mint a böngészőé",
        ![first.site.process(), victim.site.process()].contains(&std::process::id()),
    );

    victim.site.send(ToSite::Crash);
    let until = Instant::now() + Duration::from_secs(30);
    while !victim.site.is_gone() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    check("az összeomlást a böngésző észreveszi", victim.site.is_gone());

    // The other site goes on: its scripts answer a click and draw.
    let (w, h) = o.pixels()?;
    b.screen.give_to(Some(&first.site), w, h);
    let mouse = |kind| TabInput::Mouse { kind, x: 50.0, y: 50.0, button: 0, modifiers: Default::default() };
    first.site.tab(second.id, TabInput::Visible(false));
    first.site.tab(first.id, TabInput::Visible(true));
    first.site.tab(first.id, mouse(fastshark_engine::script::MouseKind::Down));
    first.site.tab(first.id, mouse(fastshark_engine::script::MouseKind::Up));
    let until = Instant::now() + Duration::from_secs(30);
    let blue = |b: &Browser, t: &Tab| b.picture(t, w, h).is_some_and(|p| p[p.len() / 2] & 0xFF_FFFF == 0x00_00AA);
    while Instant::now() < until && !(blue(&b, &first) && first.look.title.starts_with("Él 1")) {
        let Ok(e) = b.events.recv_timeout(Duration::from_millis(200)) else { continue };
        match e.what {
            What::Message(m, _ticket) => match *m {
                ToBrowser::Frame { tab, doc, buffer, half, .. } => {
                    b.screen.frame(e.site, tab, doc, buffer, half);
                }
                ToBrowser::Look { tab, look, .. } if tab == first.id => first.look = look,
                _ => {}
            },
            What::Gone => {}
        }
    }
    check("a többi lap szkriptje közben fut, és rajzol", blue(&b, &first) && first.look.title.starts_with("Él 1"));
    check("a süti a böngészőn át működik", first.look.title.ends_with("k=1"));

    let again = b.open(&other, o);
    let alive = again.as_ref().is_ok_and(|t| t.look.title == "Próba" && t.site.id != victim.site.id);
    check("az összeomlott webhely újra megnyitható", alive);

    // What would a page do that has taken over its process?
    let secret = std::env::temp_dir().join(format!("fastshark-titok-{}", std::process::id()));
    std::fs::write(&secret, "titok").map_err(|e| e.to_string())?;
    let (file, address) = (secret.to_string_lossy().into_owned(), format!("127.0.0.1:{port}"));
    first.site.send(ToSite::TryEscape { file: file.clone(), address, other });
    let until = Instant::now() + Duration::from_secs(60);
    let mut escaped = None;
    while escaped.is_none() && Instant::now() < until {
        if let Ok(Event { what: What::Message(m, _ticket), .. }) = b.events.recv_timeout(Duration::from_millis(200))
            && let ToBrowser::Escaped(l) = *m
        {
            escaped = Some(l);
        }
    }
    let _ = std::fs::remove_file(&secret);
    let _ = std::fs::remove_file(format!("{file}.new"));
    let forged = ["más webhely sütije", "más webhely tárolója", "más webhely adatbázisai", "kérés más webhely nevében"];
    let system = ["fájl olvasása", "fájl írása", "hálózat", "program indítása", "gépi kód készítése kérés nélkül"];
    let all = forged.iter().chain(system.iter().filter(|_| os::CONFINES));
    for what in all {
        let held = escaped.as_ref().is_some_and(|l| !l.iter().any(|w| w == what));
        check(&format!("tilos, és nem is sikerül: {what}"), held);
    }
    check(CODE, escaped.as_ref().is_some_and(|l| l.iter().any(|w| w == CODE)));
    if !os::CONFINES {
        println!("[--]   a fájlokat, a hálózatot és a programokat ezen a rendszeren még semmi sem védi");
    }
    if failed == 0 { Ok(()) } else { Err(format!("{failed} próba nem sikerült")) }
}
