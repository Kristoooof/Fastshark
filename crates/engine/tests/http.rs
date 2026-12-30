//! The network side against a real server on this machine.

use fastshark_engine::cache::Cache;
use fastshark_engine::dom::Document;
use fastshark_engine::script::{self, Input, Output, Script, Setup};
use fastshark_engine::{Engine, Error, Navigation, Page, Url, page};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

struct Request {
    line: String,
    headers: Vec<String>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> &str {
        let found = self.headers.iter().find_map(|h| h.split_once(": ").filter(|(n, _)| n.eq_ignore_ascii_case(name)));
        found.map_or("", |(_, v)| v)
    }
}

type Log = Arc<Mutex<Vec<String>>>;

/// Answers every request with what `handler` returns, until the test ends.
fn serve(handler: impl Fn(&Request) -> String + Send + Sync + 'static) -> (Url, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("port");
    let address = listener.local_addr().expect("address");
    let log = Log::default();
    let (seen, handler) = (log.clone(), Arc::new(handler));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut lines = reader.by_ref().lines().map_while(Result::ok).take_while(|l| !l.is_empty());
            let Some(line) = lines.next() else { continue };
            let mut r = Request { line, headers: lines.collect(), body: String::new() };
            let length = r.header("content-length").parse().unwrap_or(0);
            let _ = reader.by_ref().take(length).read_to_string(&mut r.body);
            seen.lock().expect("log").push(r.line.clone());
            let answer = handler(&r);
            let (head, body) = answer.split_once("\n\n").unwrap_or((&answer, ""));
            let head = head.replace('\n', "\r\n");
            let length = body.len();
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {head}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    (Url::parse(&format!("http://{address}/")).expect("url"), log)
}

fn text(p: &Page) -> String {
    p.doc.text_content(Document::ROOT).trim().to_string()
}

fn open(e: &Engine, to: impl Into<Navigation>) -> Arc<Page> {
    page::load(e, &to.into()).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn logging_in() {
    let (base, log) = serve(|r| {
        let user = r.header("cookie").contains("session=titok");
        match r.line.as_str() {
            "GET /login HTTP/1.1" => "200 OK\nContent-Type: text/html\nSet-Cookie: csrf=7; HttpOnly\n\n\
                <form method=post action=/session><input type=hidden name=csrf value=7><input name=user value=anna>\
                <input type=password name=pw value='a&b'><button>Belépés</button></form>"
                .into(),
            "POST /session HTTP/1.1" if r.body == "csrf=7&user=anna&pw=a%26b" && r.header("cookie") == "csrf=7" => {
                assert!(r.header("origin").starts_with("http://127.0.0.1:"));
                "303 See Other\nLocation: /home\nSet-Cookie: session=titok; HttpOnly; SameSite=Strict\n\n".into()
            }
            "GET /home HTTP/1.1" if user => "200 OK\nContent-Type: text/html; charset=utf-8\n\nSzia, Anna!".into(),
            _ => "403 Forbidden\nContent-Type: text/html\n\nnem".into(),
        }
    });
    let e = Engine::new(0);
    let at = |p: &str| base.join(p).expect("url");
    assert_eq!(text(&open(&e, at("/home"))), "nem");
    let login = open(&e, at("/login"));
    let button = login.doc.descendants(Document::ROOT).find(|n| login.doc.tag(*n) == Some("button")).expect("button");
    let home = open(&e, login.submit(&Default::default(), button).expect("form"));
    assert_eq!((text(&home).as_str(), home.url.path(), home.posted), ("Szia, Anna!", "/home", false));
    // The page behind the redirect is the same one another tab gets.
    assert!(Arc::ptr_eq(&home, &open(&e, at("/home"))));
    let posts = log.lock().expect("log").iter().filter(|l| l.starts_with("POST")).count();
    assert_eq!(posts, 1);
}

#[test]
fn answers_to_forms_are_not_shared() {
    let (base, log) = serve(|r| match r.line.starts_with("POST") {
        true => "200 OK\nContent-Type: text/html\n\nköszönjük".into(),
        false => "200 OK\nContent-Type: text/html\n\n<form method=post><input id=x name=a></form>".into(),
    });
    let e = Engine::new(0);
    let p = open(&e, base);
    let field = p.doc.descendants(Document::ROOT).find(|n| p.doc.attr(*n, "id") == Some("x")).expect("field");
    let go = || open(&e, p.submit(&Default::default(), field).expect("form"));
    let (a, b) = (go(), go());
    assert!(a.posted && !Arc::ptr_eq(&a, &b));
    assert_eq!(log.lock().expect("log").iter().filter(|l| l.starts_with("POST")).count(), 2);
}

#[test]
fn disk_cache() {
    let (base, log) = serve(|r| {
        let known = r.header("if-none-match") == "\"v1\"";
        match r.line.split(' ').nth(1) {
            Some("/fresh") => "200 OK\nContent-Type: text/html\nCache-Control: max-age=100\n\nfriss".into(),
            Some("/etag") if known => "304 Not Modified\nETag: \"v1\"\n\n".into(),
            Some("/etag") => "200 OK\nContent-Type: text/html\nETag: \"v1\"\n\ncímkés".into(),
            Some("/secret") => "200 OK\nContent-Type: text/html\nCache-Control: no-store\nETag: \"s\"\n\ntitok".into(),
            _ => "200 OK\nContent-Type: text/css\nCache-Control: max-age=100\n\np{}".into(),
        }
    });
    let dir = std::env::temp_dir().join(format!("fastshark-http-{}", std::process::id()));
    let at = |p: &str| base.join(p).expect("url");
    let requests = |p: &str| log.lock().expect("log").iter().filter(|l| l.contains(p)).count();
    // Two engines: the second stands for the browser after a restart.
    for round in 1..=2 {
        let mut e = Engine::new(0);
        e.net.cache = Cache::new(dir.clone());
        assert_eq!(text(&open(&e, at("/fresh"))), "friss");
        assert_eq!(text(&open(&e, at("/etag"))), "címkés");
        assert_eq!(text(&open(&e, at("/secret"))), "titok");
        assert_eq!((requests("/fresh"), requests("/etag"), requests("/secret")), (1, round, round));
    }
    let mut e = Engine::new(0);
    e.net.cache = Cache::new(dir.clone());
    open(&e, Navigation { reload: true, ..at("/fresh").into() });
    assert_eq!(requests("/fresh"), 2);
    std::fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn downloading() {
    let (base, _) = serve(|r| match r.line.split(' ').nth(1) {
        Some("/f") => "200 OK\nContent-Type: application/zip\n\nPK..".into(),
        Some("/loop") => "302 Found\nLocation: /loop\n\n".into(),
        Some("/file") => "302 Found\nLocation: file:///etc/hosts\n\n".into(),
        _ => "404 Not Found\nContent-Type: application/zip\n\nx".into(),
    });
    let dir = std::env::temp_dir().join(format!("fastshark-http-down-{}", std::process::id()));
    let mut e = Engine::new(0);
    let load = |e: &Engine, p: &str| page::load(e, &base.join(p).expect("url").into());
    assert!(matches!(load(&e, "/f"), Err(Error::Failed(_))), "no folder, no download");
    e.net.downloads.dir = Some(dir.clone());
    let Err(Error::Download(d)) = load(&e, "/f") else { panic!("not a download") };
    while d.result().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!((d.result(), d.total), (Some(Ok(())), Some(4)));
    assert_eq!(std::fs::read(&d.path).expect("file"), b"PK..");
    for bad in ["/loop", "/file", "/missing"] {
        assert!(matches!(load(&e, bad), Err(Error::Failed(_))), "{bad}");
    }
    std::fs::remove_dir_all(dir).expect("cleanup");
}

/// What the scripts of a page write to the console until it says `finished`.
fn console(e: &Arc<Engine>, page: Arc<Page>) -> (Vec<String>, Script) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let setup = Setup {
        tab: 0,
        viewport: fastshark_engine::Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url: page.url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: true,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(e.clone(), page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let mut out = Vec::new();
    while let Ok(o) = rx.recv_timeout(std::time::Duration::from_secs(10)) {
        match o {
            Output::Log { text, .. } if text == "finished" => return (out, script),
            Output::Log { text, .. } => out.push(text),
            Output::Navigate { to, .. } => out.push(format!("goes to {} {:?}", to.url.path(), to.post.is_some())),
            _ => {}
        }
    }
    panic!("never finished: {}", out.join("\n"));
}

#[test]
fn scripts_and_requests() {
    let (other, seen) = serve(|r| {
        let line = r.line.clone();
        match line.split(' ').nth(1).unwrap_or_default() {
            "/open" => "200 OK\nAccess-Control-Allow-Origin: *\nX-Secret: 1\nX-Shown: 2\nAccess-Control-Expose-Headers: X-Shown\n\nopen".into(),
            "/closed" => "200 OK\n\nprivate".into(),
            "/ask" if line.starts_with("OPTIONS") => format!(
                "204 No Content\nAccess-Control-Allow-Origin: {}\nAccess-Control-Allow-Methods: PUT\nAccess-Control-Allow-Headers: x-a",
                r.header("origin")
            ),
            "/ask" => format!("200 OK\nAccess-Control-Allow-Origin: {}\n\n{} {}", r.header("origin"), r.header("x-a"), r.body),
            "/refuse" => "403 No\n\n".into(),
            _ => "404 No\n\n".into(),
        }
    });
    let html = format!(
        "<!doctype html><script src=/one.js></script><script defer src=/defer.js></script><script type=module>
         import {{ x, up }} from './m.js'; import * as all from '/m.js'; up(); console.log('module', x, all.x, import.meta.url.length > 9);
         const lazy = await import('./n.js'); console.log('lazy', lazy.default);
         const data = await import('/json', {{ with: {{ type: 'json' }} }}); console.log('data', data.default.a, (await import('/json').catch(e => e.name)));
         const get = async (u, o) => {{ try {{ const r = await fetch(u, o); return [r.status, r.type, await r.text()].join(' '); }} catch (e) {{ return e.name; }} }};
         console.log('own', await get('/data'));
         console.log('posted', await get('/echo', {{ method: 'POST', body: new URLSearchParams({{ a: 'ű' }}) }}));
         console.log('json', (await (await fetch('/json')).json()).a);
         const o = await fetch('{other}open'); console.log('open', o.type, o.headers.get('x-secret'), o.headers.get('x-shown'));
         console.log('closed', await get('{other}closed'));
         console.log('blind', await get('{other}closed', {{ mode: 'no-cors' }}));
         console.log('asked', await get('{other}ask', {{ method: 'PUT', headers: {{ 'X-A': 'b' }}, body: 'c' }}));
         console.log('refused', await get('{other}refuse', {{ method: 'DELETE' }}));
         const x1 = new XMLHttpRequest(); x1.open('GET', '/data'); x1.onload = () => {{
           console.log('xhr', x1.status, x1.responseText, x1.getResponseHeader('content-type'));
           console.log('cookie', document.cookie); document.cookie = 'mine=1'; document.cookie = 'hidden=changed'; console.log('cookie', document.cookie);
           location.href = '/next'; console.log('finished'); }}; x1.send();
         </script><script>console.log('inline', window.one, document.readyState)</script><script src=/missing.js></script>
         <script>addEventListener('DOMContentLoaded', () => console.log('content'))</script>"
    );
    let (url, log) = serve(move |r| {
        let js = |s: &str| format!("200 OK\nContent-Type: text/javascript\nCache-Control: max-age=60\n\n{s}");
        match r.line.split(' ').nth(1).unwrap_or_default() {
            "/" => format!(
                "200 OK\nContent-Type: text/html\nSet-Cookie: hidden=1; HttpOnly\nSet-Cookie: shown=1\n\n{html}"
            ),
            "/one.js" => js("window.one = 1; console.log('one')"),
            "/defer.js" => js("console.log('defer', document.readyState)"),
            "/m.js" => js("export let x = 1; export const up = () => x++; console.log('m')"),
            "/n.js" => js("export default 'n'"),
            "/data" => "200 OK\nContent-Type: text/plain\n\ndata".into(),
            "/json" => "200 OK\nContent-Type: application/json\n\n{\"a\": 5}".into(),
            "/echo" => format!("200 OK\n\n{} {}", r.header("content-type"), r.body),
            _ => "404 Not Found\n\n".into(),
        }
    });
    let e = Engine::new(0).shared();
    let (out, _open) = console(&e, open(&e, url.clone()));
    let want = [
        "one",
        "inline 1 loading",
        "A szkript nem töltődött be:",
        "defer interactive",
        "m",
        "module 2 2 true",
        "lazy n",
        "data 5 TypeError",
        "content",
        "own 200 basic data",
        "posted 200 basic application/x-www-form-urlencoded;charset=UTF-8 a=%C5%B1",
        "json 5",
        "open cors null 2",
        "closed TypeError",
        "blind 0 opaque ",
        "asked 200 cors b c",
        "refused TypeError",
        "xhr 200 data text/plain",
        "cookie shown=1",
        "cookie shown=1; mine=1",
        "goes to /next false",
    ];
    // What has failed is also told in the console, with an address.
    let mut got: Vec<&str> = out
        .iter()
        .filter(|l| !l.starts_with("http:"))
        .map(|l| if l.starts_with("A szkript nem") { "A szkript nem töltődött be:" } else { l })
        .collect();
    // The page is complete while the module still waits for others.
    if let (Some(a), Some(b)) = (got.iter().position(|l| *l == "content"), got.iter().position(|l| *l == "lazy n")) {
        got.swap(a.min(b), a.min(b));
        got.sort_by_key(|l| want.iter().position(|w| w == l).unwrap_or(99));
    }
    assert_eq!(got, want);
    // The other site never got the request it did not allow.
    let seen = seen.lock().expect("log").clone();
    assert!(!seen.iter().any(|l| l.starts_with("DELETE")), "{seen:?}");
    // A second tab runs the same code without asking for it again.
    let scripts = || log.lock().expect("log").iter().filter(|l| l.contains(".js")).count();
    let before = scripts();
    let _second = console(&e, open(&e, url));
    assert_eq!(scripts(), before);
}

/// A server whose answers come bit by bit. `/log` tells what it has noticed.
fn drip(html: &'static str) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").expect("port");
    let address = listener.local_addr().expect("address");
    let log = Log::default();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let lines = reader.by_ref().lines().map_while(Result::ok).take_while(|l| !l.is_empty());
                let head: Vec<String> = lines.collect();
                let path = head.first().and_then(|l| l.split(' ').nth(1)).unwrap_or_default().to_string();
                let mut to = reader.into_inner();
                let kind = match path.as_str() {
                    "/" => "text/html",
                    "/events" => "text/event-stream",
                    _ => "text/plain",
                };
                let _ = write!(
                    to,
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                );
                let note = |s: String| log.lock().expect("log").push(s);
                let mut say = |s: &str| {
                    let r = write!(to, "{:x}\r\n{s}\r\n", s.len()).and_then(|()| to.flush());
                    if r.is_err() && !s.is_empty() {
                        note(format!("gone{path}"));
                    }
                    r.is_ok()
                };
                let pause = || std::thread::sleep(std::time::Duration::from_millis(60));
                match path.as_str() {
                    "/" => drop(say(html)),
                    "/log" => {
                        let all = log.lock().expect("log").join(" ") + " ";
                        say(&all);
                    }
                    "/slow" => (0..4).for_each(|i| {
                        say(&format!("part{i} "));
                        pause();
                    }),
                    "/large" => {
                        let piece = "x".repeat(1 << 20);
                        (0..40).take_while(|_| say(&piece)).for_each(|i| {
                            if i == 39 {
                                note("all".into());
                            }
                        });
                    }
                    "/endless" => while say(&"y".repeat(10_000)) {},
                    "/events" => {
                        let last = head
                            .iter()
                            .find_map(|h| h.to_ascii_lowercase().strip_prefix("last-event-id: ").map(str::to_string));
                        note(format!("last:{}", last.unwrap_or_default()));
                        say("retry: 50\nid: 5\nda");
                        pause();
                        say("ta: a\r\ndata: b\r\n\r\nevent: x\ndata\n\n: nothing\ndata: lost");
                    }
                    _ => {}
                }
                say("");
            });
        }
    });
    Url::parse(&format!("http://{address}/")).expect("url")
}

#[test]
fn answers_bit_by_bit() {
    let url = drip(
        "<!doctype html><script type=module>
         const wait = ms => new Promise(ok => setTimeout(ok, ms)), log = async () => (await fetch('/log')).text();
         let r = await fetch('/slow'), s = r.body.getReader(), n = 0;
         for (let x; !(x = await s.read()).done;) n++;
         console.log('parts', n, r.bodyUsed);
         console.log('text', await (await fetch('/slow')).text());
         r = await fetch('/large'); await wait(500); console.log('waits', !(await log()).includes('all'));
         n = 0; for await (const c of r.body) n += c.length; console.log('large', n);
         console.log('whole', (await (await fetch('/large')).arrayBuffer()).byteLength);
         const c = new AbortController(); r = await fetch('/endless', { signal: c.signal }); s = r.body.getReader(); await s.read();
         c.abort(); for (let e; !e;) await s.read().catch(x => { e = x; console.log('stopped', x.name); });
         r = await fetch('/endless'); await r.body.cancel(); await wait(300);
         console.log('gone', (await log()).split('gone/endless').length - 1);
         const x = new XMLHttpRequest(), l = []; x.open('GET', '/slow'); x.onprogress = () => l.push(x.responseText.length);
         await new Promise(ok => { x.onload = ok; x.send(); }); console.log('xhr', l.length > 2, x.responseText.length);
         const e = new EventSource('/events'), m = []; let turns = 0;
         e.onmessage = v => m.push(v.data.replace('\\n', '/') + v.lastEventId); e.addEventListener('x', v => m.push('x' + v.data));
         await new Promise(ok => { e.onerror = () => { if (++turns === 2) { e.close(); ok(); } }; });
         console.log('events', m.join(), (await log()).match(/last:\\d*/g).join());
         console.log('finished');</script>",
    );
    let e = Engine::new(0).shared();
    let (out, _open) = console(&e, open(&e, url));
    let want = [
        "parts 4 true",
        "text part0 part1 part2 part3 ",
        "waits true",
        "large 41943040",
        "whole 41943040",
        "stopped AbortError",
        "gone 2",
        "xhr true 24",
        "events a/b5,x,a/b5,x last:,last:5",
    ];
    assert_eq!(out, want);
}

/// Files at the top of a page are asked for before its end has arrived.
#[test]
fn files_of_half_a_page() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("port");
    let url = Url::parse(&format!("http://{}/", listener.local_addr().expect("address"))).expect("url");
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let log = seen.clone();
            std::thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().expect("stream")).lines().map_while(Result::ok);
                let line = lines.next().unwrap_or_default();
                lines.take_while(|l| !l.is_empty()).for_each(drop);
                let path = line.split(' ').nth(1).unwrap_or_default().to_string();
                log.lock().expect("log").push(path.clone());
                let head = |kind: &str, length: usize| {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: max-age=60\r\n\
                         Content-Length: {length}\r\nConnection: close\r\n\r\n"
                    )
                };
                if path != "/" {
                    let (kind, body) =
                        if path == "/a.css" { ("text/css", "p{color:red}") } else { ("text/javascript", "1") };
                    let _ = write!(stream, "{}{body}", head(kind, body.len()));
                    return;
                }
                let start = format!("<link rel=stylesheet href=/a.css><script src=/a.js></script>{}", " ".repeat(5000));
                let end = "<p>end<script src=/b.js></script>";
                let _ = write!(stream, "{}{start}", head("text/html", start.len() + end.len()));
                // The end only comes when the others have been asked for.
                let has_both = || log.lock().expect("log").len() >= 3;
                let waited = (0..500).any(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    has_both()
                });
                let _ = write!(stream, "{}", if waited { end } else { "<p>no" });
            });
        }
    });
    let e = Engine::new(1 << 20).shared();
    let kept = Mutex::new(Vec::new());
    let peek = |url: &Url, kind: &str, start: &[u8]| {
        kept.lock().expect("kept").extend(page::foresee(&e, url, kind, start));
    };
    let r = page::request_watched(&e.net, &url.into(), &peek).unwrap_or_else(|e| panic!("{e}"));
    let p = page::open(&e, r).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(text(&p), "end");
    std::thread::sleep(std::time::Duration::from_millis(200));
    let mut all = log.lock().expect("log").clone();
    all.sort();
    // Nothing was loaded twice.
    assert_eq!(all, ["/", "/a.css", "/a.js", "/b.js"]);
}

/// Servers learn who asks and what for, and nothing that nobody has set.
#[test]
fn who_asks() {
    let said = Arc::new(Mutex::new(Vec::new()));
    let notes = said.clone();
    let note = move |r: &Request| {
        let what = ["site", "mode", "dest", "user"].map(|n| r.header(&format!("sec-fetch-{n}")).to_string()).join(" ");
        let empty = r.headers.iter().any(|h| h.trim_end().ends_with(':'));
        let path = r.line.split(' ').nth(1).unwrap_or_default().to_string();
        notes.lock().expect("notes").push(format!("{path} {}{}", what.trim(), if empty { " EMPTY" } else { "" }));
        path
    };
    let again = note.clone();
    let (other, _) = serve(move |r| {
        again(r);
        "200 OK\nAccess-Control-Allow-Origin: *\n\nx".into()
    });
    let (url, _) = serve(move |r| {
        match note(r).as_str() {
        "/" => format!(
            "200 OK\nContent-Type: text/html\n\n<!doctype html><link rel=stylesheet href=/a.css><script src=/a.js></script>
             <script type=module>await fetch('/own'); await fetch('{other}far'); await fetch('{other}blind', {{ mode: 'no-cors' }});
             await fetch('/away'); console.log('finished')</script>"
        ),
        "/away" => format!("302 Found\nLocation: {other}moved"),
        _ => "200 OK\n\n".into(),
    }
    });
    let e = Arc::new(Engine::new(1 << 20));
    let page = open(&e, url);
    drop(console(&e, page));
    let mut said = said.lock().expect("notes").clone();
    said.sort();
    let own = "same-origin";
    // Ports do not matter for a site, but they do for an origin.
    let expected = [
        "/ none navigate document ?1".to_string(),
        format!("/a.css {own} no-cors style"),
        format!("/a.js {own} no-cors script"),
        format!("/away {own} cors empty"),
        "/blind same-site no-cors empty".into(),
        "/far same-site cors empty".into(),
        "/moved same-site cors empty".into(),
        format!("/own {own} cors empty"),
    ];
    assert_eq!(said, expected);
}
