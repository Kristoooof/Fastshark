//! Without a window: screenshots, memory measurements and the test of the
//! walls between sites. Pages run in the same processes as in the window.

use crate::frames::{Drawn, Frames, Wanted};
use crate::internal;
use crate::os;
use crate::profile::Profile;
use crate::proto::{Hold, Look, Open, TabEvent, TabInput, ToBrowser, ToSite};
use crate::sites::{Event, Screen, Settings, Site, Sites, What};
use fastshark_engine::capture::{self, Why};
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
    url: Url,
    site: Arc<Site>,
    look: Look,
}

struct Browser {
    sites: Arc<Sites>,
    frames: Frames,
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
        let sites = Arc::new(Sites::new(Arc::new(engine), settings, Arc::new(sink)));
        Browser { frames: Frames::new(sites.clone()), sites, events, screen: Screen::default(), next: 0 }
    }

    /// Opens a page and waits until it is loaded and has been quiet for a
    /// moment.
    fn open(&mut self, url: &Url, o: &Options) -> Result<Tab, String> {
        self.next += 1;
        let id = self.next;
        let (w, h) = o.pixels()?;
        let early = self.sites.get(url, id);
        let early = early.as_deref().ok();
        let document = match internal::fetch(&self.sites, &Profile::default(), &url.clone().into(), id, early) {
            Ok(d) => d,
            Err(Error::Failed(why)) => return Err(why),
            Err(e) => internal::written(url, page::error_html(url, &e.to_string())),
        };
        let site = self.sites.get(&document.url, id)?;
        self.screen.give_to(id, Some(&site), w, h);
        let address = document.url.clone();
        let open = Open {
            tab: id,
            doc: 1,
            url: document.url,
            posted: false,
            status: document.status,
            content_type: document.content_type,
            body: document.body,
            rules: document.rules,
            viewport: Viewport { width: o.width, height: o.height },
            scale: o.scale,
            visible: true,
            scroll: 0.0,
            referrer: None,
            history: 1.into(),
            scripts: !o.no_scripts,
            tools: false,
            kept: Default::default(),
            around: None,
            opener: None,
        };
        self.sites.open(&site, open);
        let mut tab = Tab { id, url: address.clone(), site, look: Look::default() };
        self.wait(&mut tab, o, &address)?;
        Ok(tab)
    }

    /// A page in a frame has something to say.
    fn frame_message(&mut self, site: u64, m: ToBrowser, console: bool) {
        match m {
            ToBrowser::Frame { tab, doc, buffer, half, holes, clear, .. } => {
                self.frames.frame(site, tab, doc, &Drawn { buffer, half, holes: &holes, clear });
            }
            ToBrowser::Look { tab, doc, look } => drop(self.frames.set_look(site, tab, doc, look)),
            ToBrowser::Port { port, parcel } => self.frames.port(site, port, parcel),
            ToBrowser::Event { tab, doc, event } => {
                for w in self.frames.event(site, tab, doc, event) {
                    match w {
                        Wanted::Event(_, TabEvent::Log { level, text }) if console => println!("[{level}] {text}"),
                        Wanted::Full(_, frame, on) => self.frames.set_full(frame, on),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Looks after one event, for a tab that is loaded.
    fn handle(&mut self, e: Event, tab: &mut Tab) {
        match e.what {
            What::Framed(a) => self.frames.arrived(*a),
            What::Gone => self.frames.gone(e.site),
            What::Message(m, _ticket) => match *m {
                m if m.is_of_frame() => self.frame_message(e.site, m, false),
                ToBrowser::Frame { tab, doc, buffer, half, holes, .. } => {
                    self.screen.frame(e.site, tab, doc, buffer, half);
                    self.frames.holes(tab, &holes);
                }
                ToBrowser::Look { tab: id, look, .. } if id == tab.id => tab.look = look,
                ToBrowser::Event { tab, doc, event } => drop(self.frames.event(e.site, tab, doc, event)),
                ToBrowser::Grab { id, action: Some(Hold::Open(page, wish)) } => grab(tab, id, &page, wish),
                _ => {}
            },
        }
    }

    fn wait(&mut self, tab: &mut Tab, o: &Options, url: &Url) -> Result<(), String> {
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
                What::Framed(a) => {
                    self.frames.arrived(*a);
                    continue;
                }
                What::Message(m, _) if m.is_of_frame() => {
                    self.frame_message(e.site, *m, o.console);
                    last = Instant::now();
                    continue;
                }
                What::Gone if e.site == tab.site.id => return Err("az oldal folyamata összeomlott".into()),
                What::Message(m, _ticket) if e.site == tab.site.id => match *m {
                    ToBrowser::Grab { id, action: Some(Hold::Open(page, wish)) } => {
                        grab(tab, id, &page, wish);
                        continue;
                    }
                    m => m,
                },
                _ => continue,
            };
            match m {
                ToBrowser::Frame { tab: id, doc, buffer, half, holes, .. } => {
                    self.screen.frame(e.site, id, doc, buffer, half);
                    self.frames.holes(id, &holes);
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
                    TabEvent::Opened { scripted: s } => {
                        self.frames.begin(id, &tab.site, 1, url, false);
                        self.frames.set_scale(id, o.scale);
                        scripted = s;
                    }
                    TabEvent::Loaded => loaded = true,
                    TabEvent::Fullscreen(on) => tab.site.tab(tab.id, TabInput::Fullscreen(on)),
                    // There are no windows here.
                    TabEvent::Small(Some(_)) => {
                        tab.site.tab(tab.id, TabInput::Small(fastshark_engine::script::Small::Closed(false)))
                    }
                    TabEvent::Log { level, text } => println!("[{level}] {text}"),
                    TabEvent::Dialog { id, kind, text, value } => {
                        if o.console {
                            println!("[{kind:?}] {text}");
                        }
                        tab.site.tab(tab.id, TabInput::Answer { id, value: Some(value) });
                    }
                    event if event.is_about_frames() => drop(self.frames.event(e.site, id, 1, event)),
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
        let all = Rect::new(0, 0, w as i32, h as i32);
        p.copy(half, &mut pixels, w as usize, all);
        self.frames.compose(tab.id, &mut pixels, w as i32, (0, 0), all, true);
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
            let request = String::from_utf8_lossy(&request);
            let path = request.split_ascii_whitespace().nth(1).unwrap_or_default();
            let body = "<!doctype html><title>Próba</title><body style='background:#0a0'><p id=p>0</p>\
                <script>let n = 0; onclick = () => { document.body.style.background = '#00a'; \
                const t = m => new Date(2026, m).getTimezoneOffset(), z = Intl.DateTimeFormat().resolvedOptions().timeZone; \
                document.title = 'Él ' + ++n + ` ${z} ${t(0)} ${t(6)} ` + (document.cookie = 'k=1', document.cookie) }</script>";
            let around = format!(
                "<!doctype html><title>Kívül</title><body style='margin:0'><script>onmessage = e => document.title += \
                 e.data + (e.origin === 'http://localhost:{port}')</script><iframe src='http://localhost:{port}/benn' \
                 style='display:block;border:0;width:300px;height:200px'></iframe><iframe src='http://localhost:{port}/' \
                 style='position:absolute;left:0;top:0;border:0;width:300px;height:200px;z-index:-1'></iframe>"
            );
            let inside = "<!doctype html><title>Benn</title><body style='background:#a00'><script>\
                document.cookie = 'titok=1'; parent.postMessage(' belülről ' + document.cookie + ' ', '*'); \
                onclick = () => { document.body.style.background = '#00a'; parent.postMessage(' kattintás ', '*') }</script>";
            let cookie = "<!doctype html><title>x</title><script>document.title = 'Süti: ' + document.cookie</script>";
            let register = "<!doctype html><title>x</title><script>navigator.serviceWorker.register('/kisegito.js').then(\
                () => navigator.serviceWorker.ready).then(() => { document.title = 'kész' }, e => { document.title = e })\
                </script>";
            let worker = "oninstall = e => e.waitUntil(caches.open('a').then(c => c.put('/halozat-nelkul', new Response(\
                '<!doctype html><title>tárolt</title>', { headers: { 'content-type': 'text/html' } }))));\
                onfetch = e => e.respondWith(caches.match(e.request).then(r => r || fetch(e.request)))";
            let call = "<!doctype html><title>x</title><script>(async () => { \
                const l = [0, 1].map(() => new RTCPeerConnection()), [a, b] = l, v = document.createElement('video'); let said = '';\
                l.forEach((p, i) => p.onicecandidate = e => e.candidate && l[1 - i].addIceCandidate(e.candidate));\
                setInterval(async () => { const n = [...(await b.getStats()).values()].filter(x => x.packetsReceived > 20);\
                if (said && v.videoWidth && n.length === 2) document.title = `vége: ${said} ${v.videoWidth}x${v.videoHeight}` }, 40);\
                const s = await navigator.mediaDevices.getUserMedia({ audio: true, video: { width: 64, height: 64 } });\
                for (const t of s.getTracks()) a.addTrack(t, s); const d = a.createDataChannel('x'); d.onopen = () => d.send('szia');\
                b.ondatachannel = e => e.channel.onmessage = m => said = m.data; v.muted = true;\
                b.ontrack = e => { v.srcObject = e.streams[0]; v.play() };\
                await a.setLocalDescription(); await b.setRemoteDescription(a.localDescription); await b.setLocalDescription();\
                await a.setRemoteDescription(b.localDescription) })()</script>";
            let keys = format!(
                "<!doctype html><title>x</title><script>(async () => {{ const c = navigator.credentials, b = new Uint8Array(9), \
                 fails = f => f().then(() => 'jó', e => e.name), user = {{ id: b, name: 'n', displayName: 'n' }}, rp = {{ name: 'r' }}, \
                 pubKeyCredParams = [{{ type: 'public-key', alg: -7 }}]; if (parent !== window) return parent.postMessage(\
                 await fails(() => c.get({{ publicKey: {{ challenge: b, rpId: 'localhost' }} }})), '*'); \
                 const k = await c.create({{ publicKey: {{ rp, user, pubKeyCredParams, challenge: b }} }}), \
                 a = await c.get({{ publicKey: {{ challenge: b }} }}), other = await fails(() => c.get({{ publicKey: {{ challenge: b, \
                 rpId: 'example.com' }} }})); onmessage = e => document.title = `vége: ${{a.id === k.id}} ${{other}} ${{e.data}}`; \
                 const f = document.createElement('iframe'); f.src = 'http://127.0.0.1:{port}/kulcs'; \
                 document.documentElement.append(f) }})()</script>"
            );
            // Asks the system to show one, and a worker to show another one.
            let notes = "<!doctype html><title>x</title><script>(async () => { const l = []; \
                const n = new Notification('a', { body: 'b' }); await new Promise(ok => { n.onshow = () => l.push('van'); \
                n.onerror = n.onclick = e => { l.push(e.type); if (e.type === 'error') ok(); }; n.onclose = ok; }); \
                if (Notification.permission === 'granted') { const h = new webkitSpeechRecognition(); h.interimResults = true; \
                h.lang = 'hu'; const t = await new Promise(ok => { let a = []; h.onresult = e => a.push(e.results[0][0].transcript + e.results[0].isFinal); \
                h.onend = () => ok(a); h.onerror = e => a.push(e.error); h.start(); }); l.push(t.join('+')); const m = new Promise(ok => navigator.serviceWorker.onmessage = e => ok(e.data)); \
                await navigator.serviceWorker.register('/ertesito.js', { scope: '/ert' }); const r = await navigator.serviceWorker.ready; \
                await r.showNotification('c', { data: { d: [1, 2] }, tag: 't' }); l.push((await r.getNotifications({ tag: 't' })).length, await m); } \
                document.title = `vége: ${Notification.permission} ${l}`; })()</script>";
            let teller = "onnotificationclick = e => e.waitUntil((async () => { const o = () => clients.openWindow('/').then(() => 'nyit', x => x.name), \
                m = [e.notification.title, e.notification.data.d[1], await o(), await o()]; \
                for (const c of await clients.matchAll({ includeUncontrolled: true })) c.postMessage(m); })())";
            let kind = if path.ends_with(".js") { "text/javascript" } else { "text/html" };
            let body = match path {
                "/beallit" => register,
                "/kisegito.js" => worker,
                "/kivul" => &around,
                "/benn" => inside,
                "/suti" => cookie,
                "/hivas" => call,
                "/ertesites" => notes,
                "/ertesito.js" => teller,
                "/kulcs" => &keys,
                _ => body,
            };
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Ok(port)
}

/// What `try_escape` says when scripts can be turned into machine code.
pub const CODE: &str = "gépi kód a szkriptekből";

/// A page with a frame of another site in it.
fn frames_test(b: &mut Browser, o: &Options, port: u16, check: &mut impl FnMut(&str, bool)) -> Result<(), String> {
    let url = |s: &str| Url::parse(&format!("http://{s}")).map_err(|e| e.to_string());
    let mut tab = b.open(&url(&format!("127.0.0.1:{port}/kivul"))?, o)?;
    let (w, h) = o.pixels()?;
    let color = |b: &Browser, t: &Tab| b.picture(t, w, h).map_or(0, |p| p[(50 * w + 50) as usize] & 0xFF_FFFF);
    let until = |b: &mut Browser, tab: &mut Tab, done: &dyn Fn(&Browser, &Tab) -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !done(b, tab) && Instant::now() < end {
            let Ok(e) = b.events.recv_timeout(Duration::from_millis(100)) else { continue };
            b.handle(e, tab);
        }
        done(b, tab)
    };
    let seen = until(b, &mut tab, &|b, t| color(b, t) == 0xAA_0000 && t.look.title.contains("titok=1 true"));
    check("a másik webhely felső kerete látszik, és üzenni tud", seen);
    let own = tab.site.process();
    let inside = b.frames.sites_of(tab.id);
    check("és külön folyamatban fut", !inside.is_empty() && inside.iter().all(|s| s.process() != own));
    for kind in [fastshark_engine::script::MouseKind::Down, fastshark_engine::script::MouseKind::Up] {
        let mouse = TabInput::Mouse { n: 0, kind, x: 50.0, y: 50.0, button: 0, modifiers: Default::default() };
        b.frames.input(tab.id, mouse);
    }
    let clicked = until(b, &mut tab, &|b, t| color(b, t) == 0xAA && t.look.title.contains("kattintás true"));
    check("a kattintás a kerethez jut", clicked);
    let alone = b.open(&url(&format!("localhost:{port}/suti"))?, o)?;
    check("a keret sütijét a webhely saját lapja nem látja", !alone.look.title.contains("titok"));
    Ok(())
}

/// Nobody is there to ask.
fn grab(tab: &Tab, id: u64, page: &Url, wish: capture::Wanted) {
    let site = &tab.site;
    if !crate::capture::pretends() {
        return site.refuse(id, Why::Denied);
    }
    if let Some(key) = wish.key {
        let is_shown = crate::sites::origin(&tab.url) == crate::sites::origin(page);
        return if is_shown { site.use_key(id, page, key, 0) } else { site.refuse(id, Why::Denied) };
    }
    for kind in crate::tab::kinds(&wish) {
        site.allow(&crate::sites::origin(page), kind);
    }
    site.grab(id, wish);
}

/// A page that its service worker keeps, so that no server is needed.
fn services_test(b: &mut Browser, o: &Options, port: u16, check: &mut impl FnMut(&str, bool)) -> Result<(), String> {
    let url = |s: &str| Url::parse(&format!("http://{s}")).map_err(|e| e.to_string());
    let mut tab = b.open(&url(&format!("127.0.0.1:{port}/beallit"))?, o)?;
    let end = Instant::now() + Duration::from_secs(30);
    while tab.look.title != "kész" && Instant::now() < end {
        let Ok(e) = b.events.recv_timeout(Duration::from_millis(100)) else { continue };
        b.handle(e, &mut tab);
    }
    check("egy webhely telepíthet háttérszkriptet (service worker)", tab.look.title == "kész");
    let old = tab.site.id;
    tab.site.kill();
    while !tab.site.is_gone() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(tab);
    let kept = b.open(&url(&format!("127.0.0.1:{port}/halozat-nelkul"))?, o)?;
    check(
        "a tárolt lap kiszolgáló nélkül, új folyamatból is megnyílik",
        kept.look.title == "tárolt" && kept.site.id != old,
    );
    let other = b.open(&url(&format!("localhost:{port}/halozat-nelkul"))?, o)?;
    check("más webhelynek ebből semmi sem jut", other.look.title == "Próba");
    Ok(())
}

/// Two ends of a call in one page: their packets go through the browser.
fn calls_test(b: &mut Browser, o: &Options, port: u16, check: &mut impl FnMut(&str, bool)) -> Result<(), String> {
    crate::capture::pretend();
    let url = Url::parse(&format!("http://127.0.0.1:{port}/hivas")).map_err(|e| e.to_string())?;
    let mut tab = b.open(&url, o)?;
    let end = Instant::now() + Duration::from_secs(30);
    while !tab.look.title.starts_with("vége") && Instant::now() < end {
        let Ok(e) = b.events.recv_timeout(Duration::from_millis(100)) else { continue };
        b.handle(e, &mut tab);
    }
    check("hívás két végpont között, próbakamerával, hanggal és üzenettel", tab.look.title == "vége: szia 64x64");
    Ok(())
}

/// Notifications of a page and of its worker, with somebody who clicks on each,
/// and of a page that may not show any.
fn notes_test(b: &mut Browser, o: &Options, port: u16, check: &mut impl FnMut(&str, bool)) -> Result<(), String> {
    crate::notes::choose(&format!("http://127.0.0.1:{port}"), Some(true));
    let mut titles = Vec::new();
    for host in ["127.0.0.1", "localhost"] {
        let url = Url::parse(&format!("http://{host}:{port}/ertesites")).map_err(|e| e.to_string())?;
        let mut tab = b.open(&url, o)?;
        let end = Instant::now() + Duration::from_secs(20);
        while !tab.look.title.starts_with("vége") && Instant::now() < end {
            let Ok(e) = b.events.recv_timeout(Duration::from_millis(100)) else { continue };
            b.handle(e, &mut tab);
        }
        titles.push(tab.look.title.clone());
    }
    if titles[0] != "vége: granted van,click,sziafalse+szia világtrue,1,c,2,nyit,InvalidAccessError"
        || titles[1] != "vége: default error"
    {
        println!("       {titles:?}");
        check("értesítés csak engedéllyel, kattintásra egy lap nyitható", false);
    } else {
        check("értesítés csak engedéllyel, kattintásra egy lap nyitható", true);
        check("beszédből szöveg, próbamikrofonnal", true);
    }
    Ok(())
}

/// A page makes a passkey and signs in with it; one in a frame must not.
fn keys_test(b: &mut Browser, o: &Options, port: u16, check: &mut impl FnMut(&str, bool)) -> Result<(), String> {
    let url = Url::parse(&format!("http://localhost:{port}/kulcs")).map_err(|e| e.to_string())?;
    let mut tab = b.open(&url, o)?;
    let end = Instant::now() + Duration::from_secs(20);
    while !tab.look.title.starts_with("vége") && Instant::now() < end {
        let Ok(e) = b.events.recv_timeout(Duration::from_millis(100)) else { continue };
        b.handle(e, &mut tab);
    }
    let good = tab.look.title == "vége: true SecurityError NotAllowedError";
    check("belépés jelkulccsal; más webhely nevében és idegen keretből nem lehet", good);
    Ok(())
}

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
    b.screen.give_to(first.id, Some(&first.site), w, h);
    let mouse = |kind| TabInput::Mouse { n: 0, kind, x: 50.0, y: 50.0, button: 0, modifiers: Default::default() };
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
            What::Gone | What::Framed(_) => {}
        }
    }
    check("a többi lap szkriptje közben fut, és rajzol", blue(&b, &first) && first.look.title.starts_with("Él 1"));
    check("a süti a böngészőn át működik", first.look.title.ends_with("k=1"));
    // A site that knows less than the browser would contradict itself.
    let away = |month| -fastshark_engine::time::zone_offset(month);
    let zone = format!(" {} {} {} ", fastshark_engine::time::zone(), away(1_767_225_600), away(1_782_864_000));
    check(&format!("az oldal is tudja az időzónát:{zone}"), first.look.title.contains(&zone));

    let again = b.open(&other, o);
    let alive = again.as_ref().is_ok_and(|t| t.look.title == "Próba" && t.site.id != victim.site.id);
    check("az összeomlott webhely újra megnyitható", alive);

    frames_test(&mut b, o, port, &mut check)?;

    // What would a page do that has taken over its process?
    let secret = std::env::temp_dir().join(format!("fastshark-titok-{}", std::process::id()));
    std::fs::write(&secret, "titok").map_err(|e| e.to_string())?;
    let (file, address) = (secret.to_string_lossy().into_owned(), format!("127.0.0.1:{port}"));
    if os::CONFINES {
        // There is no such folder, so all agree about its name.
        let bell = std::path::PathBuf::from(format!("{file}.bell"));
        os::listen(&bell, |_| {});
        check("a másodszor indított program eléri az elsőt", os::ring(&bell, ""));
    }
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
    let system = [
        "fájl olvasása",
        "fájl írása",
        "hálózat",
        "program indítása",
        "lap nyitása a futó böngészőben",
        "gépi kód készítése kérés nélkül",
    ];
    let all = forged.iter().chain(system.iter().filter(|_| os::CONFINES));
    for what in all {
        let held = escaped.as_ref().is_some_and(|l| !l.iter().any(|w| w == what));
        check(&format!("tilos, és nem is sikerül: {what}"), held);
    }
    check(CODE, escaped.as_ref().is_some_and(|l| l.iter().any(|w| w == CODE)));
    if !os::CONFINES {
        println!("[--]   a fájlokat, a hálózatot és a programokat ezen a rendszeren még semmi sem védi");
    }
    crate::film::try_out(&mut check).lines().for_each(|l| println!("[--]   {l}"));
    println!("[--]   {}", crate::notes::try_out());
    // It ends the process of the first page.
    calls_test(&mut b, o, port, &mut check)?;
    notes_test(&mut b, o, port, &mut check)?;
    keys_test(&mut b, o, port, &mut check)?;
    services_test(&mut b, o, port, &mut check)?;
    if failed == 0 { Ok(()) } else { Err(format!("{failed} próba nem sikerült")) }
}
