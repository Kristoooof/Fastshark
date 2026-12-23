//! The network side against a real server on this machine.

use fastshark_engine::cache::Cache;
use fastshark_engine::dom::Document;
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
