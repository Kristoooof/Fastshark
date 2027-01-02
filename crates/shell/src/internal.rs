//! Built-in pages and address bar parsing.

use crate::os;
use crate::prefs::{ENGINES, Prefs, RESTS};
use crate::profile::Profile;
use crate::sites::{Site, Sites};
use crate::tab::Arrived;
use crate::wire::Blob;
use fastshark_engine::downloads::Download;
use fastshark_engine::{Engine, Error, Navigation, Url, page, time};
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub const START: &str = "fastshark://start";

pub fn start_url() -> Url {
    Url::parse(START).expect("constant address")
}

pub fn settings_url() -> Url {
    Url::parse("fastshark://settings").expect("constant address")
}

pub fn history_url() -> Url {
    Url::parse("fastshark://history").expect("constant address")
}

pub fn downloads_url() -> Url {
    Url::parse("fastshark://downloads").expect("constant address")
}

/// A document that did not come from the network.
pub fn written(url: &Url, html: String) -> Arrived {
    let content_type = "text/html; charset=utf-8".into();
    let body = Arc::new(Blob(html.into_bytes()));
    Arrived {
        url: url.clone(),
        posted: false,
        // No server has said this.
        status: 0,
        content_type,
        body,
        rules: Default::default(),
        apart: false,
    }
}

/// Fetches any address, including the built-in ones. Web pages cannot open
/// those, so their commands (`?remove=…`) always come from the user.
/// `early` is the process that will most likely show the page.
pub fn fetch(
    sites: &Sites,
    profile: &Profile,
    to: &Navigation,
    tab: u64,
    early: Option<&Site>,
) -> Result<Arrived, Error> {
    let engine = &*sites.engine;
    let url = &to.url;
    // A window that a page has opened without an address.
    if url.as_str() == "about:blank" {
        return Ok(written(url, String::new()));
    }
    if url.scheme() != "fastshark" {
        if to.post.is_none()
            && let Some(d) = sites.serve(url, tab, None)
        {
            return Ok(d);
        }
        let peek = |url: &Url, content_type: &str, start: &[u8]| {
            if let Some(s) = early {
                sites.foresee(s, tab, url, content_type, start);
            }
        };
        let r = page::request_watched(&engine.net, to, &peek)?;
        let body = Arc::new(Blob(r.body));
        let (url, content_type) = (r.url, r.content_type);
        return Ok(Arrived {
            url,
            posted: r.posted,
            status: r.status,
            content_type,
            body,
            rules: r.rules,
            apart: r.apart,
        });
    }
    let name = url.host_str().unwrap_or_default();
    // The commands do not belong to the address of the page.
    let address = Url::parse(&format!("fastshark://{name}")).unwrap_or_else(|_| start_url());
    let commands = url.query_pairs();
    let html = match name {
        "start" => {
            for (_, v) in commands.filter(|c| c.0 == "remove") {
                if let Ok(u) = Url::parse(&v) {
                    profile.set_bookmark(&u, None)?;
                }
            }
            include_str!("start.html").replace("{bookmarks}", &bookmarks(profile))
        }
        "tools" => crate::app::tools::document(),
        "downloads" => {
            for (k, v) in commands {
                let find = |d: &Arc<Download>| d.id.to_string() == v;
                match (engine.net.downloads.list().into_iter().find(find), k.as_ref()) {
                    (Some(d), "cancel") => d.cancel.store(true, Ordering::Relaxed),
                    (Some(d), "pause") => d.pause.store(true, Ordering::Relaxed),
                    (Some(d), "resume") => engine.net.downloads.resume(d.id),
                    (Some(d), "show") => show_in_folder(&d.path),
                    _ => {}
                }
            }
            downloads_page(engine)
        }
        "data" => {
            for (k, v) in commands {
                match (k.as_ref(), v.as_ref()) {
                    ("site", s) => {
                        engine.net.cookies.clear(Some(s));
                        engine.storage.clear_site(Some(s));
                        engine.depot.clear(|o| {
                            fastshark_engine::Url::parse(o)
                                .is_ok_and(|u| fastshark_engine::cookies::partition(&u) == *s)
                        });
                    }
                    ("all", "cookies") => {
                        engine.net.cookies.clear(None);
                        engine.net.offers.clear();
                        engine.storage.clear_site(None);
                        engine.depot.clear(|_| true);
                    }
                    ("note", o) => crate::notes::choose(o, None),
                    ("all", "cache") => engine.net.cache.iter().for_each(|c| c.clear()),
                    _ => {}
                }
            }
            profile.save(engine);
            data_page(engine)
        }
        "history" => {
            let mut query = String::new();
            for (k, v) in commands {
                match k.as_ref() {
                    "q" => query = v.into_owned(),
                    "remove" => {
                        if let Ok(u) = Url::parse(&v) {
                            profile.history().remove(Some(&u));
                        }
                    }
                    "all" => profile.history().remove(None),
                    _ => {}
                }
            }
            profile.save(engine);
            history_page(profile, &query)
        }
        "settings" => {
            let (mut p, mut is_new) = (profile.prefs(), false);
            for (k, v) in commands {
                p.set(&k, &v);
                is_new = true;
            }
            if is_new {
                profile.set_prefs(p)?;
            }
            settings_page(&p, is_new)
        }
        "memory" => memory_page(sites),
        "video" => format!(
            "<!doctype html><html lang=hu><title>Videó</title><style>body{{font:15px/1.5 system-ui;max-width:900px;\
             margin:40px auto;padding:0 24px;color:#1d2b33}}</style><h1>Videó</h1><p>{}</p><p>Amit a gép videóegysége nem tud, \
             azt a Fastshark a saját dekódereivel játssza le.</p><p><a href=\"fastshark://video-proba\">Részletes próba</a> \
             (fél percig is eltarthat)</p>",
            escape(&crate::film::what_it_can()).replace('\n', "<br>")
        ),
        "video-proba" => format!(
            "<!doctype html><html lang=hu><title>Videópróba</title><style>body{{font:15px/1.5 system-ui;max-width:1100px;\
             margin:40px auto;padding:0 24px;color:#1d2b33}}pre{{white-space:pre-wrap;font:13px/1.45 monospace}}</style>\
             <h1>Videópróba</h1><pre>{}</pre>",
            escape(&crate::film::report())
        ),
        _ => return Err("Nincs ilyen beépített oldal.".to_string().into()),
    };
    Ok(written(&address, html))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

fn command(page: &str, name: &str, value: &str) -> String {
    let mut u = Url::parse("fastshark://x").expect("constant address");
    let _ = u.set_host(Some(page));
    u.query_pairs_mut().append_pair(name, value);
    escape(u.as_str())
}

fn bookmarks(profile: &Profile) -> String {
    let all = profile.bookmarks();
    if all.is_empty() {
        return "<p class=none>Még nincs könyvjelződ. A <kbd>Ctrl</kbd> <kbd>D</kbd> menti a megnyitott oldalt.</p>"
            .into();
    }
    let mut out = String::from("<ul>");
    for b in all.iter() {
        let title = if b.title.is_empty() { b.url.as_str() } else { &b.title };
        let _ = write!(
            out,
            "<li><a href=\"{}\">{}</a><a class=x href=\"{}\">Törlés</a>",
            escape(b.url.as_str()),
            escape(title),
            command("start", "remove", b.url.as_str())
        );
    }
    out + "</ul>"
}

/// `12,3 MB`
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bájt"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0).replace('.', ","),
    }
}

pub fn progress(d: &Download) -> String {
    let done = size(d.done.load(Ordering::Relaxed));
    match (d.result(), d.total) {
        (Some(Ok(())), _) => format!("Kész, {done}"),
        (Some(Err(_)), Some(t)) if d.can_resume() && d.pause.load(Ordering::Relaxed) => {
            format!("Szünetel, {done} / {}", size(t))
        }
        (Some(Err(why)), _) => format!("Nem sikerült: {why}"),
        (None, Some(t)) => format!("{done} / {}", size(t)),
        (None, None) => done,
    }
}

const LIST_STYLE: &str = "<!doctype html><html lang=hu><style>\
    body{font:15px/1.5 system-ui,sans-serif;color:#1d2b33;max-width:760px;margin:40px auto;padding:0 24px}\
    h1{font-size:28px;margin:0 0 16px}h2{font-size:18px;margin:32px 0 8px}p{color:#54666f;margin:0 0 16px}\
    table{width:100%;border-collapse:collapse}td{padding:9px 8px 9px 0;border-bottom:1px solid #d8e0e4;overflow-wrap:anywhere}\
    td+td{color:#54666f;white-space:nowrap}td:last-child{text-align:right;padding-right:0}a{color:#00658a}</style>";

fn downloads_page(engine: &Engine) -> String {
    let list = engine.net.downloads.list();
    let mut out = format!("{LIST_STYLE}<title>Letöltések</title><h1>Letöltések</h1>");
    if list.iter().any(|d| d.result().is_none()) {
        out.push_str("<meta http-equiv=refresh content=1>");
    }
    if list.is_empty() {
        out.push_str("<p>Mióta elindítottad a böngészőt, nem töltöttél le semmit.");
        return out;
    }
    out.push_str("<table>");
    for d in list.iter().rev() {
        let id = d.id.to_string();
        let link = match d.result() {
            None => {
                let pause = format!("<a href=\"{}\">Szünet</a> · ", command("downloads", "pause", &id));
                let pause = if d.can_pause() { pause } else { String::new() };
                format!("{pause}<a href=\"{}\">Megszakítás</a>", command("downloads", "cancel", &id))
            }
            Some(Err(_)) if d.can_resume() => {
                format!("<a href=\"{}\">Folytatás</a>", command("downloads", "resume", &id))
            }
            Some(Ok(())) => format!("<a href=\"{}\">Megnyitás mappában</a>", command("downloads", "show", &id)),
            Some(Err(_)) => format!("<a href=\"{}\">Újra</a>", escape(d.url.as_str())),
        };
        let _ = write!(out, "<tr><td>{}<td>{}<td>{link}", escape(&d.name()), escape(&progress(d)));
    }
    out + "</table>"
}

/// `2026. 12. 28.`, or how people call it.
fn day(t: i64, now: i64) -> (i64, String) {
    let local = |t: i64| t + i64::from(time::zone_offset(t));
    let number = local(t).div_euclid(86_400);
    let name = match local(now).div_euclid(86_400) - number {
        0 => "Ma".into(),
        1 => "Tegnap".into(),
        _ => {
            let (y, m, d, ..) = time::calendar(local(t));
            format!("{y}. {m}. {d}.")
        }
    };
    (number, name)
}

fn history_page(profile: &Profile, query: &str) -> String {
    const MOST: usize = 500;
    let mut out = format!(
        "{LIST_STYLE}<title>Előzmények</title><h1>Előzmények</h1><form><input name=q value=\"{}\" \
         placeholder='Keresés a címekben és az oldalak nevében' style='width:100%;box-sizing:border-box;padding:9px 12px;\
         font:inherit;border:1px solid #c3ced4;border-radius:6px'></form>",
        escape(query)
    );
    let (history, now) = (profile.history(), time::now());
    let (mut last, mut count) = (None, 0);
    for v in history.find(query).take(MOST) {
        count += 1;
        let (number, name) = day(v.time, now);
        if last.replace(number) != Some(number) {
            out.push_str(if count > 1 { "</table>" } else { "" });
            let _ = write!(out, "<h2>{name}</h2><table>");
        }
        let (.., hour, minute) = time::calendar(v.time + i64::from(time::zone_offset(v.time)));
        let title = if v.title.is_empty() { v.url.as_str() } else { &v.title };
        let _ = write!(
            out,
            "<tr><td style='white-space:nowrap;width:50px;color:#54666f'>{:02}:{:02}<td style='white-space:normal'>\
             <a href=\"{}\">{}</a><br><small>{}</small><td><a href=\"{}\">Törlés</a>",
            hour,
            minute,
            escape(v.url.as_str()),
            escape(title),
            escape(&v.url.as_str().chars().take(90).collect::<String>()),
            command("history", "remove", v.url.as_str())
        );
    }
    match (count, query.is_empty()) {
        (0, true) => out.push_str(
            "<p style='margin-top:24px'>Még nincs semmi. Amit megnyitsz, itt lesz; a gépedről nem kerül sehová.</p>",
        ),
        (0, false) => out.push_str("<p style='margin-top:24px'>Nincs találat.</p>"),
        _ => {
            let _ = write!(
                out,
                "</table><p style='margin-top:16px'><a href=\"{}\">Az összes előzmény törlése</a></p>",
                command("history", "all", "1")
            );
        }
    }
    out
}

fn settings_page(p: &Prefs, is_saved: bool) -> String {
    let choice = |name: &str, all: &[(String, String)], now: &str| {
        let mut out = format!("<select name={name} id={name}>");
        for (value, text) in all {
            let mark = if value == now { " selected" } else { "" };
            let _ = write!(out, "<option value=\"{value}\"{mark}>{text}");
        }
        out + "</select>"
    };
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    let yes = |b: bool| if b { "igen" } else { "nem" };
    let engines: Vec<_> = ENGINES.iter().map(|e| pair(e.0, e.1)).collect();
    let time = |m: &u32| match m {
        0 => "soha".into(),
        120 => "2 óra után".into(),
        m => format!("{m} perc után"),
    };
    let rests: Vec<_> = RESTS.iter().map(|m| (m.to_string(), time(m))).collect();
    let rows = [
        ("search", "Kereső", "Ezzel keres a címsor.", choice("search", &engines, ENGINES[p.search].0)),
        (
            "restores",
            "Induláskor",
            "Mivel kezdjen a böngésző.",
            choice("restores", &[pair("nem", "új lap"), pair("igen", "a legutóbbi lapok")], yes(p.restores)),
        ),
        (
            "look",
            "Megjelenés",
            "Azoké az oldalaké, amelyeknek van sötét változatuk, és a böngésző ablakáé.",
            choice(
                "look",
                &[pair("rendszer", "mint a rendszer"), pair("vilagos", "világos"), pair("sotet", "sötét")],
                p.look(),
            ),
        ),
        (
            "rest",
            "Háttérben lévő lapok lefagyasztása",
            "A lefagyasztott lap nem fogyaszt memóriát, egy kattintásra visszajön.",
            choice("rest", &rests, &p.rest.to_string()),
        ),
        (
            "history",
            "Előzmények megjegyzése",
            "Csak a gépeden tárolja, a címsor ezekből ajánl.",
            choice("history", &[pair("igen", "igen"), pair("nem", "nem")], yes(p.keeps_history)),
        ),
        (
            "name",
            "Bemutatkozás a webhelyeknek (próba)",
            "Firefoxként csak a név változik, a működés nem. Van webhely, amelyik ezt gyanúsnak veszi, vagy hibás oldalt \
             ad rá. A váltás a böngésző újraindítása után él.",
            choice("name", &[pair("fastshark", "Fastshark"), pair("firefox", "Firefox")], p.name()),
        ),
    ];
    let mut out = format!(
        "{LIST_STYLE}<style>select,button{{font:inherit;padding:6px 10px;border:1px solid #c3ced4;border-radius:6px;\
         background:#fff;color:inherit}}button{{background:#00658a;border-color:#00658a;color:#fff;padding:8px 22px;\
         margin-top:20px}}small{{color:#54666f}}label{{cursor:pointer}}</style>\
         <title>Beállítások</title><h1>Beállítások</h1><form><table>"
    );
    for (name, title, more, field) in rows {
        let _ = write!(out, "<tr><td><label for={name}>{title}</label><br><small>{more}</small><td>{field}");
    }
    out.push_str("</table><button>Mentés</button>");
    out.push_str(if is_saved { " <span style='margin-left:12px'>Elmentve.</span>" } else { "" });
    out + "</form><h2>További oldalak</h2><p><a href=\"fastshark://history\">Előzmények</a> · \
           <a href=\"fastshark://data\">Webhelyek adatai</a> · <a href=\"fastshark://downloads\">Letöltések</a> · \
           <a href=\"fastshark://memory\">Memória</a> · <a href=\"fastshark://video\">Videó</a></p>"
}

fn data_page(engine: &Engine) -> String {
    let mut out = format!("{LIST_STYLE}<title>Webhelyek adatai</title><h1>Webhelyek adatai</h1>");
    let sites = engine.net.cookies.sites();
    out.push_str("<h2>Sütik</h2><p>A sütik tartanak bejelentkezve. Minden webhely csak a sajátjait látja.</p>");
    if sites.is_empty() {
        out.push_str("<p>Egyik webhely sem tárol sütit.</p>");
    } else {
        out.push_str("<table>");
        for (site, n) in &sites {
            let link = command("data", "site", site);
            let _ = write!(out, "<tr><td>{}<td>{n} süti<td><a href=\"{link}\">Törlés</a>", escape(site));
        }
        let _ = write!(
            out,
            "</table><p style='margin-top:16px'><a href=\"{}\">Minden süti törlése</a></p>",
            command("data", "all", "cookies")
        );
    }
    let notes = crate::notes::choices();
    if !notes.is_empty() {
        out.push_str(
            "<h2>Értesítések</h2><p>Ezeknél a webhelyeknél döntöttél már. Törlés után újra megkérdezhetik.</p><table>",
        );
        for (origin, may) in &notes {
            let (link, word) = (command("data", "note", origin), if *may { "küldhet" } else { "nem küldhet" });
            let _ = write!(out, "<tr><td>{}<td>{word}<td><a href=\"{link}\">Törlés</a>", escape(origin));
        }
        out.push_str("</table>");
    }
    if let Some(c) = &engine.net.cache {
        let _ = write!(
            out,
            "<h2>Gyorsítótár</h2><p>Letöltött képek és stílusok, hogy a már látott oldalak gyorsabban nyíljanak meg: {}.</p>\
             <p><a href=\"{}\">Gyorsítótár ürítése</a></p>",
            size(c.size()),
            command("data", "all", "cache")
        );
    }
    out
}

/// Opens the system's file manager with the file selected where possible.
fn show_in_folder(path: &Path) {
    let folder = path.parent().unwrap_or(path);
    let mut c = std::process::Command::new(if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Its own quoting rules; file names cannot contain quotes on Windows.
        c.raw_arg(format!("/select,\"{}\"", path.display()));
        let _ = folder;
    }
    #[cfg(not(windows))]
    if cfg!(target_os = "macos") {
        c.arg("-R").arg(path);
    } else {
        c.arg(folder);
    }
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// Turns what the user typed into an address or a web search.
pub fn address_to_url(input: &str, prefs: &Prefs) -> Url {
    let s = input.trim();
    if s.is_empty() {
        return start_url();
    }
    if (s.contains("://") || s.starts_with("data:"))
        && let Ok(u) = Url::parse(s)
    {
        return u;
    }
    if let Ok(path) = Path::new(s).canonicalize()
        && path.is_file()
        && let Ok(u) = Url::from_file_path(path)
    {
        return u;
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or_default();
    let name = host.split(':').next().unwrap_or_default();
    let local = name == "localhost" || name.parse::<std::net::Ipv4Addr>().is_ok();
    let looks_like_host = local || name.contains('.') && !name.starts_with('.') && !name.ends_with('.');
    if looks_like_host && !s.contains(char::is_whitespace) {
        let scheme = if local { "http" } else { "https" };
        if let Ok(u) = Url::parse(&format!("{scheme}://{s}")) {
            return u;
        }
    }
    prefs.search_for(s)
}

fn mb(bytes: usize) -> String {
    if bytes == 0 { "–".into() } else { size(bytes as u64) }
}

fn memory_page(sites: &Sites) -> String {
    let engine = &sites.engine;
    let of = |id| os::memory_of(id).unwrap_or(0);
    let own = of(std::process::id());
    let (mut total, mut rows, mut scripts, mut free) = (own, String::new(), String::new(), false);
    let mut shared = [0; 3];
    for (site, r) in sites.reports() {
        let used = of(site.process());
        total += used;
        free |= !r.confined;
        for (n, v) in shared.iter_mut().zip([r.shared.0, r.shared.1, r.new]) {
            *n += v;
        }
        let name = match site.key.as_str() {
            "fastshark:" => "Beépített oldalak",
            "file:" => "Helyi fájlok",
            key => key,
        };
        let _ = write!(rows, "<tr><td>{}<td>{}<td>{}", escape(name), r.pages, mb(used));
        let parts = [r.scripts.iter().sum(), r.documents + r.styles, r.layouts, r.images + r.bitmaps, r.films, r.fonts];
        let rest = used.saturating_sub(parts.iter().sum());
        for v in parts.into_iter().chain([rest]) {
            let _ = write!(rows, "<td>{}", mb(v));
        }
        if r.scripts.iter().sum::<usize>() > 1 << 20 {
            let _ = write!(scripts, "<tr><td>{}", escape(name));
            for v in r.scripts.iter().take(6) {
                let _ = write!(scripts, "<td>{}", mb(*v));
            }
        }
        for (id, by) in site.film() {
            let used = of(id);
            total += used;
            let by = if by.is_empty() { String::new() } else { format!(" – {}", escape(&by)) };
            let _ = write!(rows, "<tr><td>&nbsp;&nbsp;↳ videó{by}<td><td>{}<td><td><td><td><td><td><td>", mb(used));
        }
    }
    let n = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
    let walls = if free {
        "A webhelyek külön folyamatban futnak, de ezen a rendszeren a folyamatok jogait még nem korlátozza a Fastshark."
    } else {
        "Minden webhely külön, korlátozott jogú folyamatban fut."
    };
    format!(
        include_str!("memory.html"),
        total = format_args!("{:.1} MB", total as f64 / 1048576.0).to_string().replace('.', ","),
        walls = walls,
        own = mb(own),
        rows = rows,
        scripts = scripts,
        hits = shared[0],
        same = shared[1],
        misses = shared[2],
        requests = n(&engine.net.requests),
        bytes = mb(n(&engine.net.bytes) as usize),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sites::Settings;
    use fastshark_engine::Page;

    #[test]
    fn built_in_pages() {
        let settings = Settings { isolate: false, console: false, patient: false };
        let sites = Sites::new(Arc::new(Engine::new(0)), settings, Arc::new(|_| {}));
        let (e, p) = (&sites.engine, Profile::default());
        let bad = Url::parse("https://a.com/?\"<b>").expect("url");
        p.set_bookmark(&bad, Some("<i>&\"")).expect("saved");
        let get = |u: &str| {
            let page = fetch(&sites, &p, &Url::parse(u).expect("url").into(), 0, None).map_err(|e| e.to_string())?;
            let html = String::from_utf8(page.body.0.clone()).expect("text");
            Ok::<_, String>(page::from_html(e, &page.url, &html))
        };
        let text = |p: &Page| p.doc.text_content(fastshark_engine::dom::Document::ROOT);
        let start = get(START).expect("page");
        assert!(text(&start).contains("<i>&\""));
        let is_remove = |n: &_| start.link(*n).filter(|u| u.query().is_some_and(|q| q.starts_with("remove")));
        let remove =
            start.doc.descendants(fastshark_engine::dom::Document::ROOT).find_map(|n| is_remove(&n)).expect("link");
        assert_eq!(get(remove.as_str()).expect("page").url.as_str(), START);
        assert!(p.bookmarks().is_empty());
        e.net.cookies.set("a=1", &bad, "a.com");
        assert!(text(&get("fastshark://data").expect("page")).contains("a.com"));
        get("fastshark://data?site=a.com").expect("page");
        assert!(e.net.cookies.sites().is_empty());
        assert!(
            get("fastshark://downloads").is_ok() && get("fastshark://memory").is_ok() && get("fastshark://x").is_err()
        );
        assert_eq!((size(5), size(2048), size(1_572_864)), ("5 bájt".into(), "2 KB".into(), "1,5 MB".into()));
    }

    #[test]
    fn addresses() {
        let a = |s: &str| address_to_url(s, &Prefs::default()).to_string();
        assert_eq!(a("example.com/x?y"), "https://example.com/x?y");
        assert_eq!(a("localhost:3000"), "http://localhost:3000/");
        assert_eq!(a("http://a.hu"), "http://a.hu/");
        assert_eq!(a("  "), START);
        assert_eq!(a("mi az a cápa"), "https://html.duckduckgo.com/html/?q=mi+az+a+c%C3%A1pa");
        assert_eq!(a("node.js tutorial"), "https://html.duckduckgo.com/html/?q=node.js+tutorial");
    }
}
